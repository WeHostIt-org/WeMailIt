//! The search index: what it matches, how the text is treated, scopes, paging,
//! and that every write keeps it in step.

use super::test_support::{on_postgres, test_store, testing_postgres};
use super::*;
use crate::model::{KeywordFilter, SearchFilters, SearchSort};
use crate::search::{fts_query, search_terms};

// Every test but the SQLite migrations and the FTS5 query check runs again on
// PostgreSQL; the `postgres_*` functions run there only (they pin where
// PostgreSQL's index differs from SQLite's FTS5, see `pg_schema.rs`).
on_postgres!(
    every_field_is_searched,
    cached_body_text_is_searched_while_the_body_is_cached,
    a_body_cached_before_the_index_gets_its_text_once,
    every_word_must_match_and_the_last_is_a_prefix,
    query_syntax_and_punctuation_are_plain_text,
    case_and_accents_are_ignored,
    search_is_limited_to_the_accounts_and_folder_given,
    junk_and_trash_are_searched_only_from_inside,
    results_are_paged_newest_first,
    results_are_conversations_like_the_listing,
    the_index_follows_new_mail_flags_deletes_and_removal,
    merged_conversations_are_found_as_one,
    a_slow_search_is_stopped,
    a_cancelled_search_is_stopped,
    words_sqlite_does_not_index_find_nothing_without_an_error,
    postgres_index_narrows_to_the_searched_accounts,
    postgres_query_syntax_is_never_tsquery_syntax,
    postgres_does_not_index_words_over_2047_bytes,
    postgres_phrases_past_position_16383_do_not_match,
    postgres_keeps_the_first_256_places_of_a_word,
    postgres_prefix_and_phrases_follow_the_tokens,
    postgres_accents_are_removed_from_latin_letters_only,
    attachment_names_are_searched_not_their_contents,
    filters_apply_to_every_match_before_the_page_is_cut,
    from_and_sent_to_match_names_and_addresses_as_plain_text,
    subject_dates_attachment_and_flag_filters,
    keyword_filters_ignore_ascii_case,
    folder_filters_and_junk_and_trash,
    filters_without_words_find_every_match,
    oldest_first_and_counts_per_conversation,
    searched_accounts_say_how_fresh_the_copy_is,
    pages_reach_the_thousandth_result,
    filters_never_reach_another_owners_mail,
    saved_searches_are_kept_per_owner_and_removal_is_undone,
    a_message_with_huge_headers_is_stored_and_found,
    postgres_a_refused_search_document_never_fails_the_write,
    words_with_combining_marks_are_searched,
    messages_with_huge_ids_and_subjects_are_stored_and_threaded,
);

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
    let mut store = test_store();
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

/// No filters.
pub(super) static NO_FILTERS: SearchFilters = SearchFilters {
    from: None,
    sent_to: None,
    subject: None,
    after: None,
    before: None,
    has_attachment: false,
    unread: false,
    flagged: false,
    keywords: None,
    folders: Vec::new(),
};

/// A search over `accounts`, in `folder` or every folder of the regular scope.
fn search_in(
    store: &Store,
    owner: &OwnerId,
    accounts: &[AccountId],
    folder: Option<(FolderId, ThreadScope)>,
    text: &str,
    paging: Paging,
) -> Result<SearchPage> {
    let Some(terms) = search_terms(text, 200, 10)? else {
        return Ok(SearchPage {
            items: Vec::new(),
            total: 0,
            paging,
            accounts: Vec::new(),
        });
    };
    store.search(
        owner,
        &StoreSearch {
            terms: Some(&terms),
            accounts,
            folder: folder.map(|f| f.0),
            scope: Some(folder.map_or(ThreadScope::Regular, |f| f.1)),
            filters: &NO_FILTERS,
            sort: SearchSort::Newest,
            paging,
            // No test through here is about the limit: generous, for a busy build machine.
            timeout: Duration::from_secs(60),
            cancel: None,
        },
    )
}

impl Fixture {
    /// Subjects of the conversations found in all regular folders.
    fn find(&self, text: &str) -> Vec<String> {
        self.find_in(None, text)
    }

    fn find_in(&self, folder: Option<(FolderId, ThreadScope)>, text: &str) -> Vec<String> {
        assert_index_current(&self.store);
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

/// PostgreSQL: the search index holds one document per stored message, each
/// exactly what the stored message gives now (what SQLite's triggers
/// guarantee by construction).
fn assert_index_current(store: &Store) {
    if store.conn.dialect() != wemailit_sql::Dialect::Postgres {
        return;
    }
    let ids: Vec<i64> = store
        .conn
        .query_map("SELECT id FROM messages ORDER BY id", [], |r| r.get(0))
        .unwrap();
    let rows: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM message_search", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, i64::try_from(ids.len()).unwrap(), "one document each");
    // Each document compared for the small stores (the cancel test's 20 000
    // messages are counted only).
    if ids.len() > 2_000 {
        return;
    }
    for id in ids {
        let expected = sql::search_document(&store.conn, id).unwrap().unwrap();
        let same: bool = store
            .conn
            .query_row(
                "SELECT doc = CAST(CAST(?2 AS TEXT) AS TSVECTOR) FROM message_search \
                 WHERE message_id = ?1",
                params![id, expected],
                |r| r.get(0),
            )
            .unwrap();
        assert!(same, "the document of message {id} is current");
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
    let terms = search_terms("common", 200, 10).unwrap().unwrap();
    let err = f
        .store
        .search(
            &l(),
            &StoreSearch {
                terms: Some(&terms),
                accounts: &[f.account],
                folder: None,
                scope: Some(ThreadScope::Regular),
                filters: &NO_FILTERS,
                sort: SearchSort::Newest,
                paging: Paging::first(100),
                timeout: Duration::from_nanos(1),
                cancel: None,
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

/// A search its caller gave up on stops at the next progress check, long
/// before its timeout, and the connection works normally afterwards.
#[test]
fn a_cancelled_search_is_stopped() {
    let mut f = fixture();
    let messages: Vec<_> = (1..=20_000)
        .map(|i| mail(i, &format!("Common words {i}"), i64::from(i)))
        .collect();
    f.store.insert_messages(f.inbox, &messages).unwrap();
    let terms = search_terms("common", 200, 10).unwrap().unwrap();
    let accounts = [f.account];
    let search = |cancel: Arc<AtomicBool>| StoreSearch {
        terms: Some(&terms),
        accounts: &accounts,
        folder: None,
        scope: Some(ThreadScope::Regular),
        filters: &NO_FILTERS,
        sort: SearchSort::Newest,
        paging: Paging::first(100),
        timeout: Duration::from_secs(60),
        cancel: Some(cancel),
    };
    // Cancelled before it starts: nothing runs.
    let flag = Arc::new(AtomicBool::new(true));
    assert_eq!(
        f.store.search(&l(), &search(flag)).unwrap_err(),
        SEARCH_CANCELLED
    );
    // Cancelled while it runs: the progress handler stops it.
    let flag = Arc::new(AtomicBool::new(false));
    let watched = f.store.conn.watch_probe();
    let setter = std::thread::spawn({
        let flag = flag.clone();
        move || {
            // Wait until the search has handed its flag to the connection.
            while !watched.has_cancel_flag() {
                std::thread::yield_now();
            }
            flag.store(true, Ordering::Relaxed);
        }
    });
    let started = std::time::Instant::now();
    let err = f.store.search(&l(), &search(flag)).unwrap_err();
    setter.join().unwrap();
    assert_eq!(err, SEARCH_CANCELLED);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(
        !f.store.conn.watch_probe().has_cancel_flag(),
        "the flag is gone"
    );
    // The connection works normally afterwards.
    assert_eq!(f.find("common").len(), 100);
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
        let conn = Conn::open_sqlite(&path).unwrap();
        migrations::migrate_to(&conn, 3).unwrap();
        let config = to_json(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
        conn.batch(&format!(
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

/// Words the Rust side keeps (letters to `char::is_alphanumeric`) but SQLite's
/// tokenizer drops (symbols such as the circled letter) give no results, never
/// an error, on the bundled SQLite; beside a real word they are ignored, as
/// SQLite ignores an empty phrase.
#[test]
fn words_sqlite_does_not_index_find_nothing_without_an_error() {
    let mut f = fixture();
    f.store
        .insert_messages(f.inbox, &[mail(1, "Harbour Notice", 100)])
        .unwrap();
    for (text, total) in [
        ("\u{24B6}", 0),
        ("\u{24B6}\u{24B7}", 0),
        ("\u{24B6} \u{24B7}", 0),
        ("\u{24B6} harbour", 1),
        ("harbour \u{24B6}", 1),
    ] {
        let page = search_in(&f.store, &l(), &[f.account], None, text, Paging::first(10));
        assert!(page.is_ok(), "{text:?}: {page:?}");
        assert_eq!(page.unwrap().total, total, "{text:?}");
    }
}

/// The FTS query itself is narrowed to the searched accounts: the `account`
/// column holds `a<id>` for each row, and the search's MATCH expression
/// requires one of them, with the words only in the text columns.
#[test]
fn the_index_narrows_to_the_searched_accounts() {
    let mut f = fixture();
    let bob = OwnerId::new("user:bob").unwrap();
    let (bobs, folders) = add_account(&mut f.store, &bob, "bob@example.org");
    let bob_inbox = folders
        .iter()
        .find(|x| x.role == Some(FolderRole::Inbox))
        .unwrap()
        .id;
    f.store
        .insert_messages(f.inbox, &[mail(1, "Invoice Ada", 100)])
        .unwrap();
    f.store
        .insert_messages(
            bob_inbox,
            &[mail(1, "Invoice Bob", 100), mail(2, "Invoice Bob Two", 200)],
        )
        .unwrap();
    let rows = |q: &str| -> i64 {
        f.store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM message_search WHERE message_search MATCH ?1",
                [q],
                |r| r.get(0),
            )
            .unwrap()
    };
    let fts = fts_query("invoice", 200, 10).unwrap().unwrap();
    assert_eq!(rows(&fts), 3, "every account's rows match the words alone");
    assert_eq!(rows(&search_match(&[f.account], &fts)), 1);
    assert_eq!(rows(&search_match(&[bobs], &fts)), 2);
    assert_eq!(rows(&search_match(&[f.account, bobs], &fts)), 3);
    // An account token typed as a word does not match the account column.
    let typed = fts_query(&format!("a{}", f.account.0), 200, 10)
        .unwrap()
        .unwrap();
    assert_eq!(rows(&search_match(&[f.account], &typed)), 0);
    assert_eq!(
        search_match(&[AccountId(1), AccountId(22)], "\"x\"*"),
        "account : (\"a1\" OR \"a22\") AND {subject people body} : (\"x\"*)"
    );
}

/// Migration 5: the index of a version 4 database is rebuilt with each row's
/// account, every stored message is found again, and later writes keep the
/// account.
#[test]
fn migration_5_rebuilds_the_index_with_the_account() {
    let dir = std::env::temp_dir().join(format!("wemailit-search5-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v4.sqlite3");
    let _ = std::fs::remove_file(&path);
    {
        let conn = Conn::open_sqlite(&path).unwrap();
        migrations::migrate_to(&conn, 4).unwrap();
        let config = to_json(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
        conn.batch(&format!(
            "INSERT INTO accounts (id, owner, config_json, created_at) \
               VALUES (1, 'local', '{config}', 0), (2, 'user:bob', '{config}', 0);
             INSERT INTO folders (id, account_id, path, name, role, selectable) \
               VALUES (5, 1, 'INBOX', 'INBOX', 'inbox', 1), \
                      (6, 2, 'INBOX', 'INBOX', 'inbox', 1);
             INSERT INTO conversations (id, account_id, subject_key) \
               VALUES (7, 1, 'old harbour'), (8, 2, 'harbour two');
             INSERT INTO messages (id, account_id, folder_id, conversation_id, uid, seen, \
               answered, flagged, deleted, draft, keywords_json, date, subject, from_json, \
               to_json, cc_json, in_reply_to_json, references_json, size, has_attachments, \
               snippet) VALUES \
               (10, 1, 5, 7, 1, 0, 0, 0, 0, 0, '[]', 100, 'Old Harbour', \
                '[{{\"name\":\"Ma Ria\",\"address\":\"maria@example.org\"}}]', '[]', '[]', \
                '[]', '[]', 10, 0, 'tide tables'), \
               (11, 2, 6, 8, 1, 0, 0, 0, 0, 0, '[]', 200, 'Harbour Two', '[]', '[]', \
                '[]', '[]', '[]', 10, 0, NULL);
             INSERT INTO message_bodies (message_id, account_id, raw, size, fetched_at, \
               used_at, search_text) VALUES (10, 1, X'00', 1, 0, 0, 'lighthouse keeper');"
        ))
        .unwrap();
        let columns: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('message_search')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(columns, 3, "version 4 has no account column");
    }
    let mut store = Store::open(&path).unwrap();
    assert!(store.schema_version().unwrap() >= 5);
    let find = |store: &Store, owner: &OwnerId, account: i64, text: &str| {
        search_in(
            store,
            owner,
            &[AccountId(account)],
            None,
            text,
            Paging::first(10),
        )
        .unwrap()
        .items
        .into_iter()
        .map(|r| r.conversation.id.0)
        .collect::<Vec<_>>()
    };
    let bob = OwnerId::new("user:bob").unwrap();
    assert_eq!(find(&store, &l(), 1, "harbour"), [7]);
    assert_eq!(find(&store, &l(), 1, "maria"), [7]);
    assert_eq!(find(&store, &l(), 1, "tide"), [7]);
    assert_eq!(find(&store, &l(), 1, "lighthouse"), [7]);
    assert_eq!(find(&store, &bob, 2, "harbour"), [8]);
    let rows = |store: &Store, q: &str| -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM message_search WHERE message_search MATCH ?1",
                [q],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(rows(&store, "account : \"a1\""), 1);
    assert_eq!(rows(&store, "account : \"a2\""), 1);
    // Later writes keep the account.
    store
        .insert_messages(FolderId(6), &[mail(2, "Harbour Three", 300)])
        .unwrap();
    assert_eq!(rows(&store, "account : \"a2\""), 2);
    assert_eq!(find(&store, &l(), 1, "three"), Vec::<i64>::new());
    store.remove_uids(FolderId(5), &[1]).unwrap();
    assert_eq!(rows(&store, "account : \"a1\""), 0);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Attachment file names are searched on both back ends (search.html D29),
/// never the files' contents: from `BODYSTRUCTURE` at sync, or recorded
/// once when a message stored without them is opened.
#[test]
fn attachment_names_are_searched_not_their_contents() {
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                mail(1, "Plans", 100),
                NewMessage {
                    attachment_names: Some(vec![
                        "Contract-2026.pdf".into(),
                        "harbour map.png".into(),
                    ]),
                    has_attachments: true,
                    ..mail(2, "Paperwork", 200)
                },
            ],
        )
        .unwrap();
    assert_eq!(f.find("contract"), ["Paperwork"]);
    assert_eq!(f.find("harbour map"), ["Paperwork"]);
    // A message stored without its names (before migration 34): its cached
    // body's text is searched, the names only once they are recorded.
    let raw = b"From: a@example.org\r\nSubject: Plans\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
        --b\r\nContent-Type: text/plain\r\n\r\nSee the attached drawing.\r\n\
        --b\r\nContent-Type: text/plain\r\n\
        Content-Disposition: attachment; filename=\"lighthouse-blueprint.txt\"\r\n\r\n\
        secretcontents inside the file\r\n--b--\r\n";
    let id = f.id_of(f.inbox, 1);
    let parsed = crate::mime::parse_message(id, raw).unwrap();
    let text = crate::search::body_text(&parsed.body);
    let loc = f.store.message_location(&l(), id).unwrap().unwrap();
    assert!(f
        .store
        .store_body(id, &loc, raw, true, None, &text, u64::MAX)
        .unwrap());
    assert_eq!(f.find("drawing"), ["Plans"]);
    assert_eq!(f.find("lighthouse"), Vec::<String>::new());
    let names: Vec<String> = parsed
        .body
        .attachments
        .iter()
        .filter_map(|a| a.filename.clone())
        .collect();
    assert_eq!(names, ["lighthouse-blueprint.txt"]);
    f.store.fill_attachment_names(id, &names).unwrap();
    assert_eq!(f.find("lighthouse"), ["Plans"]);
    assert_eq!(f.find("blueprint"), ["Plans"]);
    // Recorded once: a second call changes nothing.
    f.store
        .fill_attachment_names(id, &["other.pdf".into()])
        .unwrap();
    assert_eq!(f.find("other"), Vec::<String>::new());
    assert_eq!(f.find("lighthouse"), ["Plans"]);
}

// ------------------------------------------------ PostgreSQL's index only

/// A message at UID `uid` with `subject` and the cached body text `text`.
fn with_body_text(f: &mut Fixture, uid: u32, subject: &str, text: &str) {
    f.store
        .insert_messages(f.inbox, &[mail(uid, subject, i64::from(uid) * 100)])
        .unwrap();
    let id = f.id_of(f.inbox, uid);
    let loc = f.store.message_location(&l(), id).unwrap().unwrap();
    assert!(f
        .store
        .store_body(id, &loc, b"raw", false, None, text, u64::MAX)
        .unwrap());
}

/// Rows of PostgreSQL's index matching the `tsquery` text `query`.
fn pg_rows(store: &Store, query: &str) -> i64 {
    store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM message_search \
             WHERE doc @@ CAST(CAST(?1 AS TEXT) AS TSQUERY)",
            [query],
            |r| r.get(0),
        )
        .unwrap()
}

/// What `the_index_narrows_to_the_searched_accounts` checks of SQLite: the
/// `tsquery` itself requires one of the searched accounts' lexemes (`#<id>`,
/// which no typed word can give, as a `#` never belongs to a token).
fn postgres_index_narrows_to_the_searched_accounts() {
    assert!(testing_postgres());
    let mut f = fixture();
    let bob = OwnerId::new("user:bob").unwrap();
    let (bobs, folders) = add_account(&mut f.store, &bob, "bob@example.org");
    let bob_inbox = folders
        .iter()
        .find(|x| x.role == Some(FolderRole::Inbox))
        .unwrap()
        .id;
    f.store
        .insert_messages(f.inbox, &[mail(1, "Invoice Ada", 100)])
        .unwrap();
    f.store
        .insert_messages(
            bob_inbox,
            &[mail(1, "Invoice Bob", 100), mail(2, "Invoice Bob Two", 200)],
        )
        .unwrap();
    let terms = search_terms("invoice", 200, 10).unwrap().unwrap();
    let query = |accounts: &[AccountId]| {
        let ids: Vec<i64> = accounts.iter().map(|a| a.0).collect();
        terms.tsquery(&ids).unwrap()
    };
    assert_eq!(pg_rows(&f.store, "'invoice':*"), 3, "the words alone");
    assert_eq!(pg_rows(&f.store, &query(&[f.account])), 1);
    assert_eq!(pg_rows(&f.store, &query(&[bobs])), 2);
    assert_eq!(pg_rows(&f.store, &query(&[f.account, bobs])), 3);
    assert_eq!(terms.tsquery(&[]), None, "no account, no query");
    // An account lexeme typed as a word is the digits only.
    let typed = search_terms(&format!("#{}", f.account.0), 200, 10)
        .unwrap()
        .unwrap();
    assert_eq!(
        pg_rows(&f.store, &typed.tsquery(&[f.account.0]).unwrap()),
        0
    );
    assert_eq!(
        search_terms("x", 200, 10)
            .unwrap()
            .unwrap()
            .tsquery(&[1, 22])
            .unwrap(),
        "( 'x':* ) & ( '#1' | '#22' )"
    );
}

/// Text that is `tsquery` syntax is searched as words, never parsed as a
/// query: no error, and nothing but the words' tokens is matched.
fn postgres_query_syntax_is_never_tsquery_syntax() {
    assert!(testing_postgres());
    let mut f = fixture();
    f.store
        .insert_messages(f.inbox, &[mail(1, "Harbour Notice", 100)])
        .unwrap();
    for (text, found) in [
        ("!harbour", 1),
        ("!!harbour", 1),
        ("harbour & !notice", 1),
        ("harbour | treasure", 0),
        ("harbour<->notice", 1),
        ("harbour <2> notice", 0),
        ("harbour:*", 1),
        ("harb:*A", 0),
        ("notice:B", 0),
        ("'harbour'", 1),
        ("''", 0),
        ("\\", 0),
        ("\\'harbour", 1),
        ("(harbour", 1),
        ("harbour)", 1),
        (":*", 0),
        ("&", 0),
        ("|", 0),
        ("<->", 0),
        ("'#1'", 0),
        ("#1", 0),
    ] {
        let page = search_in(&f.store, &l(), &[f.account], None, text, Paging::first(10));
        assert!(page.is_ok(), "{text:?}: {page:?}");
        assert_eq!(page.unwrap().total, found, "{text:?}");
    }
}

/// PostgreSQL's longest lexeme is 2047 bytes: a longer word is not indexed
/// (SQLite's FTS5 indexes it), and searching for one finds nothing, without
/// an error. The other words of the message are indexed as usual.
fn postgres_does_not_index_words_over_2047_bytes() {
    assert!(testing_postgres());
    let mut f = fixture();
    let long = "k".repeat(3000);
    let fits = "f".repeat(2047);
    with_body_text(&mut f, 1, "Harbour Notice", &format!("{long} {fits} tide"));
    assert_eq!(f.find("harbour"), ["Harbour Notice"]);
    assert_eq!(f.find("tide"), ["Harbour Notice"]);
    // Longer than the engine's search text limit: searched here directly.
    let total = |text: &str| {
        let terms = search_terms(text, 10_000, 10).unwrap().unwrap();
        f.store
            .search(
                &l(),
                &StoreSearch {
                    terms: Some(&terms),
                    accounts: &[f.account],
                    folder: None,
                    scope: Some(ThreadScope::Regular),
                    filters: &NO_FILTERS,
                    sort: SearchSort::Newest,
                    paging: Paging::first(10),
                    timeout: Duration::from_secs(10),
                    cancel: None,
                },
            )
            .unwrap()
            .total
    };
    assert_eq!(total(&fits), 1);
    assert_eq!(total(&long), 0);
    assert_eq!(total(&format!("harbour {long}")), 0);
    // A prefix of it is not found either: it was never indexed.
    assert_eq!(f.find(&"k".repeat(100)), Vec::<String>::new());
}

/// Positions stop at 16383: a word further on is still found, but two words
/// there no longer match as a phrase (SQLite's FTS5 has no such limit).
fn postgres_phrases_past_position_16383_do_not_match() {
    assert!(testing_postgres());
    let mut f = fixture();
    let text = format!("{} ferry timetable", "w ".repeat(17_000));
    assert!(text.len() <= crate::search::MAX_SEARCH_TEXT_BYTES);
    with_body_text(&mut f, 1, "Notice", &format!("ferry timetable {text}"));
    with_body_text(&mut f, 2, "Late", &text);
    assert_eq!(f.find("timetable"), ["Late", "Notice"]);
    assert_eq!(f.find("ferry-timetable"), ["Notice"]);
}

/// A word keeps its first 256 places only: a phrase using a later place of
/// a word repeated more often does not match (it does on SQLite).
fn postgres_keeps_the_first_256_places_of_a_word() {
    assert!(testing_postgres());
    let mut f = fixture();
    with_body_text(&mut f, 1, "Early", "harbour lights");
    with_body_text(
        &mut f,
        2,
        "Repeated",
        &format!("{}lights", "harbour ".repeat(300)),
    );
    assert_eq!(f.find("lights"), ["Repeated", "Early"]);
    assert_eq!(f.find("harbour lights"), ["Repeated", "Early"]);
    assert_eq!(f.find("harbour-lights"), ["Early"]);
}

/// Prefix and phrases on PostgreSQL: a word is the phrase of its tokens
/// (split at punctuation, in order, next to each other, inside one of
/// subject, people and body), and only the last token of the last word is a
/// prefix. A run of CJK characters is one token, as in SQLite.
fn postgres_prefix_and_phrases_follow_the_tokens() {
    assert!(testing_postgres());
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                full_message(),
                mail(2, "東京 Meeting", 300),
                mail(3, "Numbers Ada", 50),
            ],
        )
        .unwrap();
    assert_eq!(f.find("ada@analyt"), ["Quarterly Numbers"]);
    assert_eq!(f.find("analytical.example"), ["Quarterly Numbers"]);
    assert!(f.find("example.analytical").is_empty(), "in order");
    assert!(
        f.find("ad@analytical").is_empty(),
        "the first token is whole"
    );
    // A phrase never runs from one column into the next: the first message's
    // subject ends with "Numbers" and its people start with "Ada".
    assert_eq!(f.find("numbers-ada"), ["Numbers Ada"]);
    assert_eq!(f.find("東"), ["東京 Meeting"], "a prefix of the run");
    assert!(f.find("京").is_empty(), "not a token of its own");
}

/// Accents are removed from Latin letters only (as SQLite's
/// `remove_diacritics 2`); Greek and Cyrillic keep theirs, and each
/// character is lower-cased on its own (a final sigma stays `ς`).
fn postgres_accents_are_removed_from_latin_letters_only() {
    assert!(testing_postgres());
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                mail(1, "Ångström Ærø", 100),
                mail(2, "οδός", 200),
                mail(3, "Йод", 300),
            ],
        )
        .unwrap();
    assert_eq!(f.find("angstrom"), ["Ångström Ærø"]);
    assert_eq!(f.find("ærø"), ["Ångström Ærø"]);
    assert_eq!(f.find("οδός"), ["οδός"]);
    assert_eq!(f.find("οδος"), Vec::<String>::new());
    assert!(f.find("ΟΔΌΣ").is_empty(), "Σ lower-cases to σ, not ς");
    assert_eq!(f.find("йод"), ["Йод"]);
    assert_eq!(f.find("иод"), Vec::<String>::new());
}

/// Distinct four-letter words (`aaaa`, `aaab`, …), numbers `from` to
/// `from + n`.
fn distinct_words(from: usize, n: usize) -> String {
    let mut out = String::with_capacity(n * 5);
    for i in from..from + n {
        let mut k = i;
        for _ in 0..4 {
            out.push(char::from(b'a' + u8::try_from(k % 26).unwrap()));
            k /= 26;
        }
        out.push(' ');
    }
    out
}

/// One message whose subject and address lists hold megabytes of distinct
/// short words (an `ENVELOPE` as large as the IMAP reader takes; as a
/// search document it is far past PostgreSQL's 1 MiB `tsvector` limit): it
/// is stored, mail of the folder after it still is, and it is found by the
/// words kept. PostgreSQL keeps the first `MAX_INDEXED_COLUMN_BYTES` of each
/// of subject and people (and at most a document's worth); SQLite's FTS5
/// keeps everything.
#[test]
fn a_message_with_huge_headers_is_stored_and_found() {
    let mut f = fixture();
    let huge = NewMessage {
        // 750 KB of distinct words: 150,000 lexemes, about 1.2 MB as a
        // whole PostgreSQL document.
        to: (0..2_000)
            .map(|i| {
                person(
                    Some(&distinct_words(150_000 + i * 100, 100)),
                    &format!("to{i}@to.example"),
                )
            })
            .collect(),
        cc: (0..50_000)
            .map(|i| person(None, &format!("cc{i}@copies{i}.example")))
            .collect(),
        ..mail(1, &format!("Harbour {}", distinct_words(0, 150_000)), 100)
    };
    f.store.insert_messages(f.inbox, &[huge]).unwrap();
    let subject = |s: Vec<String>| -> Vec<String> {
        s.into_iter()
            .map(|s| s.split(' ').next().unwrap_or_default().to_owned())
            .collect()
    };
    // The first words of the subject and the people (single words: on
    // PostgreSQL the people sit past position 16383, where phrases such as
    // `to0@to.example` no longer match).
    assert_eq!(subject(f.find("harbour")), ["Harbour"]);
    assert_eq!(subject(f.find("aaaa")), ["Harbour"]);
    assert_eq!(subject(f.find("to0")), ["Harbour"]);
    assert_eq!(
        subject(f.find(distinct_words(150_000, 1).trim())),
        ["Harbour"]
    );
    // The sync goes on: later mail of the folder is stored and found.
    f.store
        .insert_messages(f.inbox, &[mail(2, "Ferryboat Timetable", 200)])
        .unwrap();
    assert_eq!(subject(f.find("ferryboat")), ["Ferryboat"]);
    // Words past PostgreSQL's cut are not in its index; SQLite has them.
    let late_subject = distinct_words(149_999, 1);
    let late = [late_subject.trim(), "cc49999@copies49999.example"];
    for text in late {
        let found = subject(f.find(text));
        if testing_postgres() {
            assert!(found.is_empty(), "{text}");
        } else {
            assert_eq!(found, ["Harbour"], "{text}");
        }
    }
}

/// Text that does not compress: `n` letters and digits from a fixed
/// pseudo-random sequence.
fn noise(seed: u64, n: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            char::from(ALPHABET[usize::try_from(x >> 58).unwrap() % ALPHABET.len()])
        })
        .collect()
}

/// A `Message-ID`, `References` and subject of kilobytes (PostgreSQL
/// refuses an index entry over 2,704 bytes): the messages are stored, and a
/// reply naming the long id still joins its conversation.
#[test]
fn messages_with_huge_ids_and_subjects_are_stored_and_threaded() {
    let mut f = fixture();
    let long_id = format!("<{}@x>", noise(1, 8_000));
    let long_subject = noise(2, 8_000);
    let first = NewMessage {
        message_id_header: Some(long_id.clone()),
        ..mail(1, &long_subject, 100)
    };
    let reply = NewMessage {
        in_reply_to: vec![long_id.clone()],
        references: vec![format!("<{}@y>", noise(3, 8_000)), long_id],
        from: first.from.clone(),
        ..mail(2, &format!("Re: {long_subject}"), 200)
    };
    f.store.insert_messages(f.inbox, &[first]).unwrap();
    f.store.insert_messages(f.inbox, &[reply]).unwrap();
    let conversation = |uid: u32| -> i64 {
        f.store
            .conn
            .query_row(
                "SELECT conversation_id FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![f.inbox.0, uid],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(conversation(1), conversation(2));
    let stored: i64 = f
        .store
        .conn
        .query_row(
            "SELECT length(message_id_header) FROM messages WHERE uid = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // Kept whole on SQLite, cut to what an index takes on PostgreSQL.
    let expected = if testing_postgres() {
        sql::PG_MAX_KEY_BYTES
    } else {
        8_004
    };
    assert_eq!(stored, i64::try_from(expected).unwrap());
}

/// PostgreSQL: should it refuse a search document all the same, the write
/// it follows still happens. The refused message gets its account lexeme
/// alone (stored and listed, its words not found), the rest of the batch
/// its documents, and the next write of it brings its document back.
fn postgres_a_refused_search_document_never_fails_the_write() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            sql::REFUSE_DOCUMENTS_WITH.with(|r| *r.borrow_mut() = None);
        }
    }
    assert!(testing_postgres());
    let _reset = Reset;
    sql::REFUSE_DOCUMENTS_WITH.with(|r| *r.borrow_mut() = Some("poison".into()));
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                mail(1, "Harbour Notice", 100),
                mail(2, "Poison Pill", 200),
                mail(3, "Tide Table", 300),
            ],
        )
        .unwrap();
    let total = |f: &Fixture, text: &str| {
        search_in(&f.store, &l(), &[f.account], None, text, Paging::first(10))
            .unwrap()
            .total
    };
    assert_eq!(total(&f, "harbour"), 1);
    assert_eq!(total(&f, "tide"), 1);
    assert_eq!(total(&f, "poison"), 0);
    assert_eq!(total(&f, "pill"), 0);
    let poisoned = f.id_of(f.inbox, 2);
    let account_only: bool = f
        .store
        .conn
        .query_row(
            "SELECT doc = CAST(CAST(?2 AS TEXT) AS TSVECTOR) FROM message_search \
             WHERE message_id = ?1",
            params![
                poisoned.0,
                crate::search::account_only_tsvector(f.account.0)
            ],
            |r| r.get(0),
        )
        .unwrap();
    assert!(account_only);
    let stored: i64 = f
        .store
        .conn
        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, 3, "all three stored");
    // Later mail of the folder is stored and found.
    f.store
        .insert_messages(f.inbox, &[mail(4, "Ferry Times", 400)])
        .unwrap();
    assert_eq!(total(&f, "ferry"), 1);
    // Taken again: the next write of the message writes its document.
    sql::REFUSE_DOCUMENTS_WITH.with(|r| *r.borrow_mut() = None);
    let loc = f.store.message_location(&l(), poisoned).unwrap().unwrap();
    assert!(f
        .store
        .store_body(poisoned, &loc, b"raw", false, None, "", u64::MAX)
        .unwrap());
    assert_eq!(f.find("poison"), ["Poison Pill"]);
}

/// Scripts whose words carry combining marks (Devanagari vowel signs and
/// virama, Thai tone marks, Arabic harakat), searched on both back ends.
/// Whole words and their beginnings are found on both, the same way, and a
/// word typed without its marks is not. They differ in one thing: SQLite's
/// `unicode61` takes a mark (categories Mn, Mc, Me) as a separator, so the
/// part of a word after a mark is a word of its own there (`าว` of `ข่าว`,
/// `दी` of `हिन्दी`); PostgreSQL's tokens keep the marks inside the word, so
/// that part finds nothing (see the docs, "Mail Store On PostgreSQL").
#[test]
fn words_with_combining_marks_are_searched() {
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                mail(1, "हिन्दी समाचार", 100),
                mail(2, "ข่าว ภาษาไทย", 200),
                mail(3, "مَرْحَبًا بالعالم", 300),
            ],
        )
        .unwrap();
    // Found the same on both back ends.
    for (text, found) in [
        ("हिन्दी", 1),
        ("हिन", 1),
        ("हि", 1),
        ("ह", 1),
        ("समाचार", 1),
        ("हिन्दी समाचार", 1),
        ("ข่าว", 1),
        ("ขาว", 0),
        ("ข", 1),
        ("ภาษาไทย", 1),
        ("ภาษา", 1),
        ("مَرْحَبًا", 1),
        ("مرحبا", 0),
        ("مَر", 1),
        ("بالعالم", 1),
        ("رحبا", 0),
        ("ि", 0),
    ] {
        assert_eq!(f.find(text).len(), found, "{text}");
    }
    // The part of a word after a mark: a word of its own on SQLite only.
    let after_mark = usize::from(!testing_postgres());
    for text in ["าว", "दी", "न्दी", "ح"] {
        assert_eq!(f.find(text).len(), after_mark, "{text}");
    }
}

// ------------------------------------------- filters (search.html D7–D11)

/// A store search of `accounts` of `owner` with `filters`: `text` may be
/// blank (then only the filters).
#[allow(clippy::too_many_arguments)]
fn filtered_in(
    store: &Store,
    owner: &OwnerId,
    accounts: &[AccountId],
    text: &str,
    filters: &SearchFilters,
    scope: Option<ThreadScope>,
    sort: SearchSort,
    paging: Paging,
) -> SearchPage {
    assert_index_current(store);
    let terms = search_terms(text, 200, 10).unwrap();
    store
        .search(
            owner,
            &StoreSearch {
                terms: terms.as_ref(),
                accounts,
                folder: None,
                scope,
                filters,
                sort,
                paging,
                timeout: Duration::from_secs(30),
                cancel: None,
            },
        )
        .unwrap()
}

impl Fixture {
    /// The page of a search of the fixture's account, regular folders,
    /// newest first.
    fn filtered(&self, text: &str, filters: &SearchFilters) -> SearchPage {
        self.filtered_scope(text, filters, Some(ThreadScope::Regular))
    }

    fn filtered_scope(
        &self,
        text: &str,
        filters: &SearchFilters,
        scope: Option<ThreadScope>,
    ) -> SearchPage {
        filtered_in(
            &self.store,
            &l(),
            &[self.account],
            text,
            filters,
            scope,
            SearchSort::Newest,
            Paging::first(100),
        )
    }

    /// Subjects found, newest first.
    fn found(&self, text: &str, filters: &SearchFilters) -> Vec<String> {
        subjects(&self.filtered(text, filters))
    }
}

fn subjects(page: &SearchPage) -> Vec<String> {
    page.items
        .iter()
        .map(|r| r.conversation.subject.clone().unwrap_or_default())
        .collect()
}

fn seen(mut m: NewMessage, seen: bool) -> NewMessage {
    m.flags.seen = seen;
    m
}

/// A filter is applied by the store over every match, before the page is
/// cut: the unread ones among 250 matches are all counted and the first
/// page holds 100 of them (D7: never only the 100 returned).
#[test]
fn filters_apply_to_every_match_before_the_page_is_cut() {
    let mut f = fixture();
    let messages: Vec<_> = (1..=250)
        .map(|i| seen(mail(i, &format!("Report {i}"), i64::from(i)), i % 2 == 0))
        .collect();
    f.store.insert_messages(f.inbox, &messages).unwrap();
    let unread = SearchFilters {
        unread: true,
        ..SearchFilters::default()
    };
    let page = f.filtered("report", &unread);
    assert_eq!(page.total, 125);
    assert_eq!(page.items.len(), 100);
    assert_eq!(
        page.items[0].conversation.subject.as_deref(),
        Some("Report 249")
    );
    assert!(page.items.iter().all(|r| r.conversation.unread_count == 1));
    assert_eq!(f.filtered("report", &SearchFilters::default()).total, 250);
}

/// From matches a sender's name or address, Sent To a `To` or `Cc`
/// recipient's (D11), ASCII letters without regard to case; `%`, `_` and
/// `\` are plain characters, never wildcards.
#[test]
fn from_and_sent_to_match_names_and_addresses_as_plain_text() {
    let mut f = fixture();
    let with = |uid, subject: &str, from: EmailAddress, to: Vec<EmailAddress>, cc| NewMessage {
        from: vec![from],
        to,
        cc,
        ..mail(uid, subject, i64::from(uid) * 10)
    };
    f.store
        .insert_messages(
            f.inbox,
            &[
                with(
                    1,
                    "One",
                    person(Some("Ada Lovelace"), "ada@example.org"),
                    vec![person(None, "bob@example.net")],
                    Vec::new(),
                ),
                with(
                    2,
                    "Two",
                    person(None, "cy@example.org"),
                    Vec::new(),
                    vec![person(Some("Bob Builder"), "builder@site.example")],
                ),
                with(
                    3,
                    "Three",
                    person(None, "100%_sure@x.example"),
                    Vec::new(),
                    Vec::new(),
                ),
                with(
                    4,
                    "Four",
                    person(None, "100xysure@x.example"),
                    Vec::new(),
                    Vec::new(),
                ),
                with(
                    5,
                    "Five",
                    person(Some("Back\\slash"), "b@x.example"),
                    Vec::new(),
                    Vec::new(),
                ),
            ],
        )
        .unwrap();
    let from = |t: &str| SearchFilters {
        from: Some(t.into()),
        ..SearchFilters::default()
    };
    let sent_to = |t: &str| SearchFilters {
        sent_to: Some(t.into()),
        ..SearchFilters::default()
    };
    assert_eq!(f.found("", &from("LOVELACE")), ["One"]);
    assert_eq!(f.found("", &from("ada@example")), ["One"]);
    assert_eq!(f.found("", &from("100%_")), ["Three"]);
    assert_eq!(f.found("", &from("%")), ["Three"]);
    assert_eq!(f.found("", &from("_")), ["Three"]);
    assert_eq!(f.found("", &from("\\")), ["Five"]);
    assert_eq!(f.found("", &from("bob")), Vec::<String>::new());
    assert_eq!(f.found("", &sent_to("bob")), ["Two", "One"]);
    assert_eq!(f.found("", &sent_to("Builder")), ["Two"]);
    assert_eq!(f.found("", &sent_to("lovelace")), Vec::<String>::new());
    // With words: both must hold.
    assert_eq!(f.found("one", &sent_to("bob")), ["One"]);
    assert_eq!(f.found("two", &from("ada")), Vec::<String>::new());
}

/// Subject words, the date range (the message's date, else when it was
/// received; `before` excluded), the attachment marker and the flags.
#[test]
fn subject_dates_attachment_and_flag_filters() {
    let mut f = fixture();
    let mut lunch = mail(2, "Budget lunch", 2000);
    lunch.flags.flagged = true;
    let mut undated = mail(4, "Budget memo", 0);
    undated.date = None;
    undated.internal_date = Some(2500);
    f.store
        .insert_messages(
            f.inbox,
            &[
                NewMessage {
                    has_attachments: true,
                    ..mail(1, "Quarterly budget review", 1000)
                },
                lunch,
                mail(3, "Holiday plans", 3000),
                undated,
            ],
        )
        .unwrap();
    let subject = |t: &str| SearchFilters {
        subject: Some(t.into()),
        ..SearchFilters::default()
    };
    let range = |after: Option<i64>, before: Option<i64>| SearchFilters {
        after,
        before,
        ..SearchFilters::default()
    };
    assert_eq!(
        f.found("", &subject("BUDGET")),
        ["Budget memo", "Budget lunch", "Quarterly budget review"]
    );
    assert_eq!(
        f.found("", &subject("review budget")),
        ["Quarterly budget review"]
    );
    assert_eq!(f.found("", &subject("_")), Vec::<String>::new());
    assert_eq!(
        f.found("", &range(Some(1500), None)),
        ["Holiday plans", "Budget memo", "Budget lunch"]
    );
    assert_eq!(
        f.found("", &range(None, Some(2000))),
        ["Quarterly budget review"]
    );
    assert_eq!(
        f.found("", &range(Some(2000), Some(3000))),
        ["Budget memo", "Budget lunch"]
    );
    let attachment = SearchFilters {
        has_attachment: true,
        ..SearchFilters::default()
    };
    assert_eq!(f.found("", &attachment), ["Quarterly budget review"]);
    let flagged = SearchFilters {
        flagged: true,
        ..SearchFilters::default()
    };
    assert_eq!(f.found("", &flagged), ["Budget lunch"]);
    assert_eq!(f.found("budget", &flagged), ["Budget lunch"]);
    assert_eq!(f.found("holiday", &flagged), Vec::<String>::new());
}

/// The tag filter: any of the keywords, or none of them, ASCII case
/// ignored as everywhere tags are compared.
#[test]
fn keyword_filters_ignore_ascii_case() {
    let mut f = fixture();
    let tagged = |uid, subject: &str, keywords: &[&str]| {
        let mut m = mail(uid, subject, i64::from(uid) * 10);
        m.flags.keywords = keywords.iter().map(|k| (*k).to_owned()).collect();
        m
    };
    f.store
        .insert_messages(
            f.inbox,
            &[
                tagged(1, "Labelled", &["$Label1"]),
                tagged(2, "Work item", &["Work", "$Forwarded"]),
                tagged(3, "Plain", &[]),
            ],
        )
        .unwrap();
    let any = |k: &[&str]| SearchFilters {
        keywords: Some(KeywordFilter::AnyOf(
            k.iter().map(|s| (*s).to_owned()).collect(),
        )),
        ..SearchFilters::default()
    };
    let none = |k: &[&str]| SearchFilters {
        keywords: Some(KeywordFilter::NoneOf(
            k.iter().map(|s| (*s).to_owned()).collect(),
        )),
        ..SearchFilters::default()
    };
    assert_eq!(f.found("", &any(&["$label1"])), ["Labelled"]);
    assert_eq!(
        f.found("", &any(&["WORK", "$LABEL1"])),
        ["Work item", "Labelled"]
    );
    assert_eq!(f.found("", &any(&["%"])), Vec::<String>::new());
    assert_eq!(f.found("", &none(&["work"])), ["Plain", "Labelled"]);
}

/// Junk and Trash are left out unless the scope includes them (D2); the
/// folder filter searches exactly the folders it names, whatever their
/// role; each result names the folder of its newest match.
#[test]
fn folder_filters_and_junk_and_trash() {
    let mut f = fixture();
    f.store
        .insert_messages(f.inbox, &[mail(1, "Alpha one", 10)])
        .unwrap();
    f.store
        .insert_messages(f.sent, &[mail(2, "Alpha two", 20)])
        .unwrap();
    f.store
        .insert_messages(f.junk, &[mail(3, "Alpha spam", 30)])
        .unwrap();
    f.store
        .insert_messages(f.trash, &[mail(4, "Alpha bin", 40)])
        .unwrap();
    let none = SearchFilters::default();
    assert_eq!(f.found("alpha", &none), ["Alpha two", "Alpha one"]);
    let all = f.filtered_scope("alpha", &none, None);
    assert_eq!(
        subjects(&all),
        ["Alpha bin", "Alpha spam", "Alpha two", "Alpha one"]
    );
    assert_eq!(all.items[0].folder_id, f.trash);
    assert_eq!(all.items[1].folder_id, f.junk);
    let folders = |list: Vec<FolderId>| SearchFilters {
        folders: list,
        ..SearchFilters::default()
    };
    assert_eq!(f.found("alpha", &folders(vec![f.junk])), ["Alpha spam"]);
    assert_eq!(
        f.found("alpha", &folders(vec![f.inbox, f.trash])),
        ["Alpha bin", "Alpha one"]
    );
    assert_eq!(f.found("", &folders(vec![f.sent])), ["Alpha two"]);
}

/// With filters and no words, the search is every message matching the
/// filters (D7), in the same scope rules.
#[test]
fn filters_without_words_find_every_match() {
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                seen(mail(1, "Read one", 10), true),
                seen(mail(2, "Unread one", 20), false),
            ],
        )
        .unwrap();
    f.store
        .insert_messages(f.trash, &[seen(mail(3, "Unread binned", 30), false)])
        .unwrap();
    let unread = SearchFilters {
        unread: true,
        ..SearchFilters::default()
    };
    assert_eq!(f.found("", &unread), ["Unread one"]);
    assert_eq!(
        subjects(&f.filtered_scope("", &unread, None)),
        ["Unread binned", "Unread one"]
    );
}

/// Oldest First orders by the conversation's newest match ascending; each
/// result says how many of its messages match ("2 of 3 match") and in how
/// many folders the conversation is.
#[test]
fn oldest_first_and_counts_per_conversation() {
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                NewMessage {
                    snippet: Some("train tickets".into()),
                    ..mail(1, "Trip", 100)
                },
                NewMessage {
                    snippet: Some("hotel booking".into()),
                    in_reply_to: vec!["<m1-100@x>".into()],
                    ..mail(2, "Re: Trip", 200)
                },
                NewMessage {
                    snippet: Some("a train museum".into()),
                    ..mail(4, "Museum", 50)
                },
            ],
        )
        .unwrap();
    f.store
        .insert_messages(
            f.sent,
            &[NewMessage {
                snippet: Some("train times".into()),
                in_reply_to: vec!["<m2-200@x>".into()],
                ..mail(3, "Re: Trip", 300)
            }],
        )
        .unwrap();
    let newest = f.filtered("train", &SearchFilters::default());
    // The conversation is named by its first message, as in a folder.
    assert_eq!(subjects(&newest), ["Trip", "Museum"]);
    let trip = &newest.items[0];
    assert_eq!(trip.conversation.message_count, 3);
    assert_eq!(trip.matched_messages, 2);
    assert_eq!(trip.folder_count, 2);
    assert_eq!(trip.folder_id, f.sent);
    assert_eq!(newest.items[1].matched_messages, 1);
    assert_eq!(newest.items[1].folder_count, 1);
    let oldest = filtered_in(
        &f.store,
        &l(),
        &[f.account],
        "train",
        &SearchFilters::default(),
        Some(ThreadScope::Regular),
        SearchSort::Oldest,
        Paging::first(100),
    );
    assert_eq!(subjects(&oldest), ["Museum", "Trip"]);
}

/// Each searched account says how many of its searched folders never
/// synced, how fresh the others are, and its last sync outcome (D19, D20).
#[test]
fn searched_accounts_say_how_fresh_the_copy_is() {
    let mut f = fixture();
    f.store
        .insert_messages(f.inbox, &[mail(1, "Hello", 10)])
        .unwrap();
    let none = SearchFilters::default();
    let page = f.filtered("hello", &none);
    assert_eq!(page.accounts.len(), 1);
    let a = page.accounts[0];
    assert_eq!(a.account_id, f.account);
    assert_eq!((a.folders, a.unsynced_folders), (2, 2));
    assert_eq!(
        (a.synced_up_to, a.last_synced, a.outcome),
        (None, None, None)
    );
    for (folder, at) in [(f.inbox, 500_i64), (f.sent, 700)] {
        f.store
            .conn
            .execute(
                "UPDATE folders SET last_synced_at = ?1 WHERE id = ?2",
                params![at, folder.0],
            )
            .unwrap();
    }
    f.store
        .set_sync_outcome(&l(), f.account, SyncOutcome::PasswordNeeded)
        .unwrap();
    let a = f.filtered("hello", &none).accounts[0];
    assert_eq!((a.folders, a.unsynced_folders), (2, 0));
    assert_eq!((a.synced_up_to, a.last_synced), (Some(500), Some(700)));
    assert_eq!(
        a.outcome.map(|o| o.outcome),
        Some(SyncOutcome::PasswordNeeded)
    );
    // Junk and Trash too: four folders, two never synced. Nothing found
    // still says so.
    let all = f.filtered_scope("nothinghere", &none, None);
    assert_eq!(all.total, 0);
    assert_eq!(
        (all.accounts[0].folders, all.accounts[0].unsynced_folders),
        (4, 2)
    );
}

/// Pages reach the thousandth result (Show 100 More, D17); the total counts
/// every match.
#[test]
fn pages_reach_the_thousandth_result() {
    let mut f = fixture();
    let messages: Vec<_> = (1..=1005)
        .map(|i| mail(i, &format!("Ticket {i}"), i64::from(i)))
        .collect();
    f.store.insert_messages(f.inbox, &messages).unwrap();
    let page = filtered_in(
        &f.store,
        &l(),
        &[f.account],
        "ticket",
        &SearchFilters::default(),
        Some(ThreadScope::Regular),
        SearchSort::Newest,
        Paging {
            offset: 900,
            limit: 100,
        },
    );
    assert_eq!(page.total, 1005);
    assert_eq!(page.items.len(), 100);
    assert_eq!(
        page.items[0].conversation.subject.as_deref(),
        Some("Ticket 105")
    );
    assert_eq!(
        page.items[99].conversation.subject.as_deref(),
        Some("Ticket 6")
    );
}

/// The store checks the owner in every filtered query too: another owner's
/// account or folder, named in the account list or the folder filter,
/// finds nothing (the engine refuses them before as "not found").
#[test]
fn filters_never_reach_another_owners_mail() {
    let mut f = fixture();
    let bob = OwnerId::new("user:bob").unwrap();
    let (bobs, folders) = add_account(&mut f.store, &bob, "bob@example.org");
    let bobs_inbox = folders
        .iter()
        .find(|x| x.role == Some(FolderRole::Inbox))
        .unwrap()
        .id;
    f.store
        .insert_messages(bobs_inbox, &[seen(mail(1, "Secret plan", 10), false)])
        .unwrap();
    f.store
        .insert_messages(f.inbox, &[seen(mail(1, "Open plan", 10), false)])
        .unwrap();
    let unread = SearchFilters {
        unread: true,
        ..SearchFilters::default()
    };
    let run = |accounts: &[AccountId], text: &str, filters: &SearchFilters| {
        subjects(&filtered_in(
            &f.store,
            &l(),
            accounts,
            text,
            filters,
            None,
            SearchSort::Newest,
            Paging::first(100),
        ))
    };
    assert_eq!(run(&[f.account, bobs], "", &unread), ["Open plan"]);
    assert_eq!(run(&[bobs], "plan", &unread), Vec::<String>::new());
    let theirs = SearchFilters {
        folders: vec![bobs_inbox],
        ..SearchFilters::default()
    };
    assert_eq!(run(&[f.account], "", &theirs), Vec::<String>::new());
    assert_eq!(
        run(&[f.account, bobs], "plan", &theirs),
        Vec::<String>::new()
    );
    // Bob finds his own.
    let bobs_page = filtered_in(
        &f.store,
        &bob,
        &[bobs],
        "",
        &unread,
        None,
        SearchSort::Newest,
        Paging::first(100),
    );
    assert_eq!(subjects(&bobs_page), ["Secret plan"]);
}

/// Saved searches are each owner's own, at most 20 listed; removing one
/// keeps it for Undo and it is never deleted (D24).
#[test]
#[allow(clippy::too_many_lines)]
fn saved_searches_are_kept_per_owner_and_removal_is_undone() {
    use crate::model::{SavedSearchQuery, SavedSearchRefusal, MAX_SAVED_SEARCHES};
    let mut f = fixture();
    let bob = OwnerId::new("user:bob").unwrap();
    let query = SavedSearchQuery {
        text: "invoice".into(),
        has_attachment: true,
        date_preset: Some("last30Days".into()),
        ..SavedSearchQuery::default()
    };
    let now = 1_000_000;
    let first = f
        .store
        .create_saved_search(&l(), "Bank", &query, now)
        .unwrap()
        .unwrap();
    assert_eq!(first.query, query);
    assert_eq!(f.store.saved_searches(&bob, now).unwrap(), Vec::new());
    // Another owner cannot change, remove or restore it.
    assert_eq!(
        f.store.remove_saved_search(&bob, first.id, now).unwrap(),
        Err(SavedSearchRefusal::NotFound)
    );
    assert_eq!(
        f.store
            .change_saved_search(&bob, first.id, Some("Mine"), None, now)
            .unwrap(),
        Err(SavedSearchRefusal::NotFound)
    );
    let renamed = f
        .store
        .change_saved_search(&l(), first.id, Some("Bank Mail"), None, now + 1)
        .unwrap()
        .unwrap();
    assert_eq!(
        (renamed.name.as_str(), &renamed.query),
        ("Bank Mail", &query)
    );
    for i in 1..MAX_SAVED_SEARCHES {
        f.store
            .create_saved_search(&l(), &format!("S{i}"), &query, now)
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        f.store
            .create_saved_search(&l(), "One Too Many", &query, now)
            .unwrap(),
        Err(SavedSearchRefusal::Full)
    );
    let removed = f
        .store
        .remove_saved_search(&l(), first.id, now + 10)
        .unwrap()
        .unwrap();
    assert_eq!(removed.removed_at, Some(now + 10));
    let list = f.store.saved_searches(&l(), now + 20).unwrap();
    assert_eq!(list.len(), MAX_SAVED_SEARCHES);
    assert_eq!(list.last().unwrap().id, first.id);
    // Undo while 20 are listed again is refused; after removing another it
    // works.
    f.store
        .create_saved_search(&l(), "Fills The Gap", &query, now + 30)
        .unwrap()
        .unwrap();
    assert_eq!(
        f.store
            .restore_saved_search(&l(), first.id, now + 40)
            .unwrap(),
        Err(SavedSearchRefusal::Full)
    );
    let other = list[0].id;
    f.store
        .remove_saved_search(&l(), other, now + 50)
        .unwrap()
        .unwrap();
    let back = f
        .store
        .restore_saved_search(&l(), first.id, now + 60)
        .unwrap()
        .unwrap();
    assert_eq!(back.removed_at, None);
    // Removal stays recoverable: a year later the removed one is still
    // listed as removed, and nothing was deleted (no rule in the mockup
    // allows a permanent delete).
    let later = now + 365 * 24 * 60 * 60;
    let rows = |store: &Store| -> i64 {
        store
            .conn
            .query_row("SELECT COUNT(*) FROM saved_searches", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(rows(&f.store), 21);
    let kept = f.store.saved_searches(&l(), later).unwrap();
    assert!(kept
        .iter()
        .any(|s| s.id == other && s.removed_at == Some(now + 50)));
    f.store
        .remove_saved_search(&l(), back.id, later)
        .unwrap()
        .unwrap();
    let after = f
        .store
        .create_saved_search(&l(), "After", &query, later)
        .unwrap()
        .unwrap();
    assert_eq!(rows(&f.store), 22);
    // 20 listed again: make room, then the year-old removal is undone.
    f.store
        .remove_saved_search(&l(), after.id, later)
        .unwrap()
        .unwrap();
    let restored = f
        .store
        .restore_saved_search(&l(), other, later + 1)
        .unwrap()
        .unwrap();
    assert_eq!(restored.removed_at, None);
}
