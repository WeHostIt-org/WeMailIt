//! Searching on the mail server (`engine/server_search.rs`) against the fake
//! IMAP server: what is sent (quoting, literals, `CHARSET`, `RETURN`), the
//! bounds, refusals, time-outs, the one-at-a-time turn and ownership.

use std::time::Duration;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, Scope, ServerSearchCaps};
use crate::error::{Error, ErrorCode};
use crate::imap::fake::{FakeConfig, FakeServer, Hold, Spec};
use crate::imap::session::Connector;
use crate::model::{
    Account, Folder, ServerFolderOutcome, ServerSearch, ServerSearchField, ServerSearchResults,
};
use crate::owner::OwnerId;
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::tls::TlsSource;

struct Fixture {
    server: FakeServer,
    engine: Scope,
    account: Account,
}

/// A synced account: INBOX holds "Plan" and "Lunch", Archive "Old plan",
/// Trash "Plan in trash", Spam (Junk) "Plan spam".
async fn setup(prepare: impl FnOnce(&FakeServer)) -> Fixture {
    let config = FakeConfig::default();
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
    server.add_mailbox("Spam", Some("\\Junk"));
    server.add("INBOX", &Spec::new("a@example.org", "Plan"));
    server.add("INBOX", &Spec::new("b@example.org", "Lunch"));
    server.add("Archive", &Spec::new("c@example.org", "Old plan"));
    server.add("Trash", &Spec::new("d@example.org", "Plan in trash"));
    server.add("Spam", &Spec::new("e@example.org", "Plan spam"));
    server.with(|s| {
        s.internal_dates = vec![
            ("Archive".into(), 1, "01-Jun-2024 10:00:00 +0000".into()),
            ("INBOX".into(), 1, "03-Jun-2024 10:00:00 +0000".into()),
            ("INBOX".into(), 2, "04-Jun-2024 10:00:00 +0000".into()),
        ];
    });
    prepare(&server);
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        EngineLimits::default(),
    );
    let mut account_config = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
    account_config.imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
    let account = engine
        .add_account(account_config, Secret::from(password.as_str()))
        .await
        .unwrap();
    engine.sync_account(account.id).await.unwrap();
    server.with(|s| s.commands.clear());
    Fixture {
        server,
        engine,
        account,
    }
}

fn caps() -> ServerSearchCaps {
    ServerSearchCaps {
        folders: 25,
        folder_time: Duration::from_secs(10),
        total_time: Duration::from_secs(20),
    }
}

impl Fixture {
    async fn folder(&self, name: &str) -> Folder {
        self.engine
            .list_folders(self.account.id)
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("no folder {name}"))
    }

    fn query(&self, text: &str) -> ServerSearch {
        ServerSearch::new(self.account.id, text)
    }

    async fn find(&self, query: ServerSearch) -> Result<ServerSearchResults, Error> {
        self.engine.search_server_within(query, caps()).await
    }

    async fn code(&self, query: ServerSearch, caps: ServerSearchCaps) -> (ErrorCode, String) {
        let err = self
            .engine
            .search_server_within(query, caps)
            .await
            .unwrap_err();
        let mail = self.engine.client_error(&err);
        (mail.code, mail.message)
    }

    /// The `UID SEARCH` commands the server received, without the sync's.
    fn searches(&self) -> Vec<String> {
        self.server.with(|s| {
            s.commands
                .iter()
                .filter(|c| c.starts_with("UID SEARCH") && !c.starts_with("UID SEARCH UID"))
                .cloned()
                .collect()
        })
    }

    fn commands(&self) -> Vec<String> {
        self.server.with(|s| s.commands.clone())
    }

    fn logins(&self) -> u32 {
        self.server.with(|s| s.logins)
    }
}

#[tokio::test]
async fn finds_downloaded_and_new_mail_newest_first_and_stores_nothing() {
    let f = setup(|_| {}).await;
    // Arrives after the sync: not downloaded.
    let new_uid = f.server.add(
        "INBOX",
        &Spec::new("n@example.org", "Plan B").with_attachment(),
    );
    f.server.with(|s| {
        s.internal_dates
            .push(("INBOX".into(), new_uid, "05-Jun-2024 10:00:00 +0000".into()));
    });
    let inbox = f.folder("INBOX").await;
    let archive = f.folder("Archive").await;
    let trash = f.folder("Trash").await;
    let spam = f.folder("Spam").await;
    let before = inbox.total_count;

    let found = f.find(f.query("plan")).await.unwrap();
    let subjects: Vec<_> = found.hits.iter().map(|h| h.subject.clone()).collect();
    assert_eq!(
        subjects,
        vec![
            Some("Plan B".to_owned()),
            Some("Plan".to_owned()),
            Some("Old plan".to_owned())
        ]
    );
    let new = &found.hits[0];
    assert_eq!((new.folder_id, new.uid), (inbox.id, new_uid));
    assert_eq!((new.message, new.conversation), (None, None));
    assert!(new.has_attachments);
    assert_eq!(new.from[0].address, "bob@example.org");
    assert!(new.snippet.as_deref().unwrap_or("").contains("Body of"));
    assert_eq!(new.uidvalidity, 1000);
    let old = &found.hits[1];
    assert!(old.message.is_some() && old.conversation.is_some());
    assert_eq!(found.hits[2].folder_id, archive.id);
    assert!(found.hits[2].message.is_some());
    assert_eq!(found.matched, 3);
    assert!(!found.more);
    assert!(found.complete);
    // Junk and Trash are left out unless asked.
    assert!(found
        .folders
        .iter()
        .all(|o| o.folder != trash.id && o.folder != spam.id));
    assert!(found
        .folders
        .iter()
        .all(|o| matches!(o.outcome, ServerFolderOutcome::Searched { .. })));

    // Read-only on the server, and nothing stored.
    let commands = f.commands();
    assert!(commands.iter().any(|c| c.starts_with("EXAMINE")));
    assert!(
        !commands
            .iter()
            .any(|c| c.starts_with("SELECT") || c.starts_with("UID STORE")),
        "{commands:?}"
    );
    assert!(f
        .searches()
        .iter()
        .all(|c| c == "UID SEARCH UNDELETED TEXT \"plan\""));
    assert_eq!(f.folder("INBOX").await.total_count, before);
    assert_eq!(f.server.flags("INBOX", new_uid), Some(Vec::new()));

    let mut everywhere = f.query("plan");
    everywhere.include_trash_and_junk = true;
    let found = f.find(everywhere).await.unwrap();
    assert_eq!(found.matched, 5);
    assert!(found.hits.iter().any(|h| h.folder_id == trash.id));
    assert!(found.hits.iter().any(|h| h.folder_id == spam.id));

    // One folder, Trash included when it is the one named.
    let mut only = f.query("plan");
    only.folder = Some(trash.id);
    let found = f.find(only).await.unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.folders.len(), 1);
    assert_eq!(found.folders[0].folder, trash.id);
}

#[tokio::test]
async fn typed_text_goes_out_quoted_never_as_imap_syntax() {
    let f = setup(|s| {
        s.add(
            "INBOX",
            &Spec::new("q@example.org", "Re: \"x\" {5} back\\slash (ALL) OR"),
        );
    })
    .await;
    let mut q = f.query("\"x\" {5} back\\slash (ALL) OR");
    q.field = ServerSearchField::Subject;
    let found = f.find(q).await.unwrap();
    assert_eq!(found.hits.len(), 1, "{:?}", f.searches());
    assert_eq!(
        f.searches()[0],
        "UID SEARCH UNDELETED SUBJECT \"\\\"x\\\"\" SUBJECT \"{5}\" \
         SUBJECT \"back\\\\slash\" SUBJECT \"(ALL)\" SUBJECT \"OR\""
    );

    // Line breaks and other control characters are refused before anything
    // is sent: no connection at all.
    let logins = f.logins();
    let sent = f.commands().len();
    for bad in [
        "plan\r\nA1 DELETE INBOX",
        "plan\nx",
        "plan\rx",
        "plan\0x",
        "plan\tx",
        "plan\u{1b}[0m",
    ] {
        let (code, _) = f.code(f.query(bad), caps()).await;
        assert_eq!(code, ErrorCode::InvalidInput, "{bad:?}");
    }
    assert_eq!(f.logins(), logins);
    assert_eq!(f.commands().len(), sent);
}

#[tokio::test]
async fn non_ascii_text_goes_as_a_utf8_literal_and_a_refusal_is_typed() {
    let f = setup(|s| {
        s.add("INBOX", &Spec::new("g@example.org", "Grüße aus Köln"));
    })
    .await;
    let mut q = f.query("grüße");
    q.field = ServerSearchField::Subject;
    let found = f.find(q.clone()).await.unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].subject.as_deref(), Some("Grüße aus Köln"));
    // `grüße` is 7 bytes of UTF-8, sent as a literal (LITERAL+ here).
    assert_eq!(
        f.searches()[0],
        "UID SEARCH CHARSET UTF-8 UNDELETED SUBJECT \0LIT7\0grüße"
    );

    // A server that searches US-ASCII only: refused plainly, asked once.
    f.server.with(|s| {
        s.no_utf8_search = true;
        s.commands.clear();
    });
    let (code, message) = f.code(q, caps()).await;
    assert_eq!(code, ErrorCode::Refused);
    assert!(message.contains("cannot search for this text"), "{message}");
    assert_eq!(f.searches().len(), 1);
    // Plain ASCII text needs no CHARSET and still works there.
    assert_eq!(f.find(f.query("plan")).await.unwrap().matched, 2);
}

#[tokio::test]
async fn esearch_is_used_only_when_the_server_lists_it() {
    let f = setup(|_| {}).await;
    let plain = f.find(f.query("plan")).await.unwrap();
    assert!(f.searches().iter().all(|c| !c.contains("RETURN")));
    f.server.with(|s| {
        s.esearch = true;
        s.commands.clear();
    });
    let compact = f.find(f.query("plan")).await.unwrap();
    assert!(
        f.searches()
            .iter()
            .all(|c| c == "UID SEARCH RETURN (ALL) UNDELETED TEXT \"plan\""),
        "{:?}",
        f.searches()
    );
    assert_eq!(plain, compact);
}

#[tokio::test]
async fn hits_are_capped_newest_first_and_more_is_said() {
    let f = setup(|s| {
        for n in 0..5 {
            s.add(
                "INBOX",
                &Spec::new(&format!("r{n}@example.org"), &format!("Report {n}")),
            );
        }
    })
    .await;
    let mut q = f.query("report");
    q.limit = 2;
    let found = f.find(q).await.unwrap();
    // Same received time: the higher UID first.
    let uids: Vec<u32> = found.hits.iter().map(|h| h.uid).collect();
    assert_eq!(uids, vec![7, 6]);
    assert_eq!(found.matched, 5);
    assert!(found.more);
    assert!(found.complete);
    // Only the kept matches are read.
    assert!(f
        .commands()
        .iter()
        .any(|c| c == "UID FETCH 6:7 (UID FLAGS INTERNALDATE)"));

    let mut many = f.query("report");
    many.limit = 100_000;
    assert_eq!(f.find(many).await.unwrap().hits.len(), 5);

    // The folder cap: the rest is said to be not searched.
    f.server.with(|s| s.commands.clear());
    let found = f
        .engine
        .search_server_within(
            f.query("plan"),
            ServerSearchCaps {
                folders: 1,
                ..caps()
            },
        )
        .await
        .unwrap();
    assert!(!found.complete);
    assert!(matches!(
        found.folders[0].outcome,
        ServerFolderOutcome::Searched { matched: 1 }
    ));
    assert!(found.folders[1..]
        .iter()
        .all(|o| o.outcome == ServerFolderOutcome::NotSearched));
    assert_eq!(f.searches().len(), 1, "one folder searched");
    assert!(
        !f.commands()
            .iter()
            .any(|c| c.starts_with("EXAMINE \"Archive\"")),
        "{:?}",
        f.commands()
    );
}

#[tokio::test]
async fn unread_flagged_and_dates_narrow_the_search() {
    let f = setup(|s| {
        s.set_flags("INBOX", 1, &["\\Flagged"]);
        s.set_flags("INBOX", 2, &["\\Seen"]);
    })
    .await;
    let mut q = f.query("");
    q.unread = true;
    q.flagged = true;
    let found = f.find(q).await.unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].subject.as_deref(), Some("Plan"));
    assert!(found.hits[0].flags.flagged);

    let mut q = f.query("");
    q.since = Some(jiff::civil::date(2024, 6, 4));
    q.before = Some(jiff::civil::date(2024, 6, 5));
    let found = f.find(q).await.unwrap();
    let subjects: Vec<_> = found.hits.iter().map(|h| h.subject.clone()).collect();
    assert_eq!(subjects, vec![Some("Lunch".to_owned())]);
    let searches = f.searches();
    assert_eq!(searches[0], "UID SEARCH UNDELETED UNSEEN FLAGGED");
    assert_eq!(
        searches.last().unwrap(),
        "UID SEARCH UNDELETED SINCE 4-Jun-2024 BEFORE 5-Jun-2024"
    );
}

#[tokio::test]
async fn refusals_are_typed_and_carry_no_server_text() {
    let f = setup(|_| {}).await;
    let inbox = f.folder("INBOX").await;
    f.server.with(|s| {
        s.fail = vec![(
            "UID SEARCH".into(),
            "NO [SERVERBUG] secret-mailbox-words".into(),
        )];
    });
    let mut one = f.query("plan");
    one.folder = Some(inbox.id);
    let (code, message) = f.code(one, caps()).await;
    assert_eq!(code, ErrorCode::Refused);
    assert!(!message.contains("secret"), "{message}");

    // Among several folders: that one is refused, the others searched.
    f.server.with(|s| {
        s.fail = vec![(
            "UID SEARCH".into(),
            "NO [SERVERBUG] secret-mailbox-words".into(),
        )];
    });
    let found = f.find(f.query("plan")).await.unwrap();
    assert_eq!(found.folders[0].folder, inbox.id);
    assert_eq!(found.folders[0].outcome, ServerFolderOutcome::Refused);
    assert!(!found.complete);
    assert_eq!(found.hits.len(), 1, "Archive's");

    // A folder gone from the server: EXAMINE is refused, the rest goes on.
    f.server.remove_mailbox("Archive");
    let archive = f.folder("Archive").await;
    let found = f.find(f.query("plan")).await.unwrap();
    let outcome = found.folders.iter().find(|o| o.folder == archive.id);
    assert_eq!(outcome.unwrap().outcome, ServerFolderOutcome::Refused);
    assert_eq!(found.hits.len(), 1, "INBOX's");

    // An answer that cannot be read: the search stops there.
    f.server
        .with(|s| s.inject = vec![("UID SEARCH".into(), "* SEARCH 1 x".into())]);
    let (code, message) = f.code(f.query("plan"), caps()).await;
    assert_eq!(code, ErrorCode::ServerRejected);
    assert!(!message.contains("SEARCH 1"), "{message}");
}

#[tokio::test]
async fn time_outs_are_typed_and_give_the_turn_back() {
    let f = setup(|_| {}).await;
    let short = ServerSearchCaps {
        folders: 25,
        folder_time: Duration::from_millis(300),
        total_time: Duration::from_secs(5),
    };
    let hold = Hold::new("UID SEARCH");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let (code, _) = f.code(f.query("plan"), short).await;
    assert_eq!(code, ErrorCode::Timeout);

    // The whole search's time, too.
    let hold = Hold::new("UID SEARCH");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let (code, _) = f
        .code(
            f.query("plan"),
            ServerSearchCaps {
                folders: 25,
                folder_time: Duration::from_secs(5),
                total_time: Duration::from_millis(300),
            },
        )
        .await;
    assert_eq!(code, ErrorCode::Timeout);

    // The turn was given back: the next search runs.
    assert_eq!(f.find(f.query("plan")).await.unwrap().matched, 2);
}

#[tokio::test]
async fn a_second_search_of_the_same_person_is_busy() {
    let f = setup(|_| {}).await;
    let hold = Hold::new("UID SEARCH");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let first = f.find(f.query("plan"));
    let second = async {
        hold.reached.notified().await;
        let busy = f.engine.search_server_within(f.query("plan"), caps()).await;
        hold.release.notify_one();
        busy
    };
    let (first, second) = tokio::join!(first, second);
    assert_eq!(first.unwrap().matched, 2);
    let err = second.unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::Busy);
    // Another person is not held up by this one's turn: refused only as
    // not found, for the account is not theirs.
}

#[tokio::test]
async fn another_persons_account_or_folder_is_not_found() {
    let f = setup(|_| {}).await;
    let logins = f.logins();
    let mallory = f.engine.for_owner(OwnerId::new("mallory").unwrap());
    let err = mallory
        .search_server(ServerSearch::new(f.account.id, "plan"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);

    // A handle that does not see the account.
    let hidden = f
        .engine
        .for_owner(f.engine.owner().clone())
        .without_accounts(&[f.account.id]);
    let err = hidden
        .search_server(ServerSearch::new(f.account.id, "plan"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);

    // A folder id that is not this account's.
    let mut q = f.query("plan");
    q.folder = Some(crate::model::FolderId(9_999));
    let (code, _) = f.code(q, caps()).await;
    assert_eq!(code, ErrorCode::NotFound);
    assert_eq!(f.logins(), logins, "nothing was asked of the server");

    // The owner's own handle works.
    let own = f.engine.for_owner(f.engine.owner().clone());
    assert_eq!(
        own.search_server(ServerSearch::new(f.account.id, "plan"))
            .await
            .unwrap()
            .matched,
        2
    );
}
