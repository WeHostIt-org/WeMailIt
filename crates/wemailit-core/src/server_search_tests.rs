//! Searching on the mail server (`engine/server_search.rs`) against the fake
//! IMAP server: what is sent (quoting, literals, `CHARSET`, `RETURN`), the
//! bounds, refusals, time-outs, the one-at-a-time turn and ownership.

use std::time::Duration;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{
    Engine, EngineLimits, Scope, ServerSearchCaps, HIT_ADDRESSES, HIT_ADDRESS_CHARS,
    HIT_SNIPPET_CHARS, HIT_SUBJECT_CHARS,
};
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

/// From, Sent To (`OR TO … CC …`) and subject words go out as fixed keys
/// with quoted text (search.html D22), and narrow the search; they are
/// checked like the words before anything is sent.
#[tokio::test]
async fn sender_recipient_and_subject_conditions_go_out_quoted() {
    let f = setup(|s| {
        s.add(
            "INBOX",
            &Spec {
                from: "carol@example.org".into(),
                ..Spec::new("c@example.org", "Quarter plan")
            },
        );
        s.add("INBOX", &Spec::new("b@example.org", "Quarter plan"));
    })
    .await;
    let mut q = f.query("");
    q.from = Some("carol".into());
    q.sent_to = Some("ada\" OR ALL".into());
    q.subject = Some("quarter plan".into());
    let found = f
        .find(q)
        .await
        .unwrap_or_else(|e| panic!("{e:?} {:?}", f.searches()));
    assert_eq!(
        f.searches()[0],
        "UID SEARCH UNDELETED FROM \"carol\" OR TO \"ada\\\" OR ALL\" CC \"ada\\\" OR ALL\" \
         SUBJECT \"quarter\" SUBJECT \"plan\""
    );
    assert_eq!(found.hits.len(), 0, "nobody is To or Cc that text");
    let mut q = f.query("");
    q.from = Some("carol".into());
    q.sent_to = Some("ada@example".into());
    let found = f.find(q).await.unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].from[0].address, "carol@example.org");

    let logins = f.logins();
    for (field, bad) in [
        ("from", "a\r\nA1 LOGOUT"),
        ("sent_to", "x\u{0}"),
        ("subject", &"w ".repeat(11)),
    ] {
        let mut q = f.query("");
        match field {
            "from" => q.from = Some(bad.to_owned()),
            "sent_to" => q.sent_to = Some(bad.to_owned()),
            _ => q.subject = Some(bad.to_owned()),
        }
        let (code, _) = f.code(q, caps()).await;
        assert_eq!(code, ErrorCode::InvalidInput, "{field}");
    }
    assert_eq!(f.logins(), logins);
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
    // Matches are left out: not complete (an older-UID match could have a
    // later received date than a hit).
    assert!(!found.complete);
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
}

#[tokio::test]
async fn another_person_is_not_held_up_while_one_searches() {
    let f = setup(|_| {}).await;
    // Bea has her own account on the same server.
    let bea = f.engine.for_owner(OwnerId::new("bea").unwrap());
    let mut config = AccountConfig::mailcow("Bea", "bea@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", f.server.port, TransportSecurity::None);
    // A test-only password the fake accepts for her (same mailboxes).
    f.server.with(|s| {
        s.users
            .push(("bea@example.org".into(), "bea-test-password".into()));
    });
    let account = bea
        .add_account(config, Secret::from("bea-test-password"))
        .await
        .unwrap();
    bea.sync_account(account.id).await.unwrap();

    let hold = Hold::new("UID SEARCH");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let first = f.find(f.query("plan"));
    let other = async {
        hold.reached.notified().await;
        // Ada's search is held on the server; Bea's runs to the end.
        let found = bea
            .search_server(ServerSearch::new(account.id, "plan"))
            .await;
        hold.release.notify_one();
        found
    };
    let (first, other) = tokio::join!(first, other);
    assert_eq!(first.unwrap().matched, 2);
    let other = other.unwrap();
    assert_eq!(other.matched, 2);
    assert!(other.hits.iter().all(|h| h.account_id == account.id));
}

#[tokio::test]
async fn literals_wait_for_the_server_without_literal_plus() {
    let f = setup(|s| {
        s.with(|st| st.no_literal_plus = true);
        s.add("INBOX", &Spec::new("g@example.org", "Grüße aus Köln"));
    })
    .await;
    let inbox = f.folder("INBOX").await;
    let mut q = f.query("grüße");
    q.field = ServerSearchField::Subject;
    // Sent after the server's `+`: found as with LITERAL+.
    let found = f.find(q.clone()).await.unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].subject.as_deref(), Some("Grüße aus Köln"));

    // The server refuses the literal instead of `+`: the command ends there
    // (`CommandFailed { command: "literal" }`), typed by its code.
    f.server.with(|s| {
        s.refuse_literal = Some("NO [BADCHARSET (US-ASCII)] No".into());
        s.commands.clear();
    });
    let mut one = q.clone();
    one.folder = Some(inbox.id);
    let (code, message) = f.code(one.clone(), caps()).await;
    assert_eq!(code, ErrorCode::Refused);
    assert!(message.contains("cannot search for this text"), "{message}");
    // It was announced as a synchronising literal, `{7}`, not `{7+}`.
    assert_eq!(
        f.searches(),
        vec!["UID SEARCH CHARSET UTF-8 UNDELETED SUBJECT {7}".to_owned()]
    );

    // Another refusal: that folder is refused, the connection goes on.
    f.server
        .with(|s| s.refuse_literal = Some("NO [CANNOT] secret words".into()));
    let (code, message) = f.code(one, caps()).await;
    assert_eq!(code, ErrorCode::Refused);
    assert!(!message.contains("secret"), "{message}");
    f.server
        .with(|s| s.refuse_literal = Some("NO [CANNOT] secret words".into()));
    let found = f.find(q).await.unwrap();
    assert_eq!(found.folders[0].folder, inbox.id);
    assert_eq!(found.folders[0].outcome, ServerFolderOutcome::Refused);
    assert!(found.folders[1..]
        .iter()
        .all(|o| matches!(o.outcome, ServerFolderOutcome::Searched { .. })));
    assert!(!found.complete);
}

#[tokio::test]
async fn hostile_search_answers_stay_within_the_folder() {
    let f = setup(|s| s.with(|st| st.esearch = true)).await;
    let inbox = f.folder("INBOX").await;
    let mut q = f.query("plan");
    q.folder = Some(inbox.id);
    // Every UID there is, reversed and overlapping ranges, UID 0, on
    // several lines: kept to the newest few, the count to what the folder
    // holds (2 messages).
    f.server.with(|s| {
        s.inject = vec![
            ("UID SEARCH".into(), "* ESEARCH UID ALL 1:4294967295".into()),
            (
                "UID SEARCH".into(),
                "* ESEARCH UID ALL 9:2,0,5:5,4:6".into(),
            ),
            ("UID SEARCH".into(), "* SEARCH 1 1 1".into()),
        ];
    });
    let found = f.find(q.clone()).await.unwrap();
    assert_eq!(found.matched, 2);
    assert_eq!(
        found.folders[0].outcome,
        ServerFolderOutcome::Searched { matched: 2 }
    );
    // The newest 50 UIDs asked for do not exist: no hits, and said so.
    assert_eq!(found.hits.len(), 0);
    assert!(found.more && !found.complete);
    let fetches: Vec<String> = f
        .commands()
        .into_iter()
        .filter(|c| c.starts_with("UID FETCH"))
        .collect();
    assert_eq!(
        fetches,
        vec!["UID FETCH 4294967246:4294967295 (UID FLAGS INTERNALDATE)".to_owned()]
    );

    // `*` is not a UID: the answer cannot be read, plainly refused.
    f.server
        .with(|s| s.inject = vec![("UID SEARCH".into(), "* ESEARCH UID ALL 1:*".into())]);
    let (code, _) = f.code(q, caps()).await;
    assert_eq!(code, ErrorCode::ServerRejected);
}

/// An untagged `FETCH` answer for `uid` of the fake's messages.
fn fetch_answer(uid: u32, flags: &str) -> String {
    format!("* {uid} FETCH (UID {uid} FLAGS ({flags}) INTERNALDATE \"09-Jun-2024 10:00:00 +0000\")")
}

#[tokio::test]
async fn repeated_and_unasked_fetch_answers_are_dropped() {
    let f = setup(|_| {}).await;
    let inbox = f.folder("INBOX").await;
    let mut q = f.query("");
    q.folder = Some(inbox.id);
    q.unread = true;
    // UIDs 1 and 2 match; the first answer of each counts.
    f.server.with(|s| {
        s.inject = vec![
            ("UID FETCH".into(), fetch_answer(1, "\\Flagged")),
            ("UID FETCH".into(), fetch_answer(1, "\\Flagged")),
            ("UID FETCH".into(), fetch_answer(2, "\\Flagged")),
            ("UID FETCH".into(), fetch_answer(77, "\\Flagged")),
        ];
    });
    let found = f.find(q.clone()).await.unwrap();
    let uids: Vec<u32> = found.hits.iter().map(|h| h.uid).collect();
    assert_eq!(uids, vec![2, 1]);
    assert!(found.hits.iter().all(|h| !h.flags.flagged));
    assert!(
        found.complete,
        "no repeat wastes a hit or marks it incomplete"
    );

    // Far more answers than asked for: that folder is not used.
    f.server.with(|s| {
        s.inject = (0..20)
            .map(|_| ("UID FETCH".into(), fetch_answer(1, "")))
            .collect();
    });
    let (code, _) = f.code(q, caps()).await;
    assert_eq!(code, ErrorCode::ServerRejected);

    // The same in the details of a hit that is not downloaded.
    let new_uid = f.server.add("INBOX", &Spec::new("n@example.org", "Plan B"));
    let mut plan = f.query("plan");
    plan.folder = Some(inbox.id);
    let hold = Hold::new("UID FETCH").after(1);
    f.server.with(|s| s.hold = Some(hold.clone()));
    let search = f.find(plan);
    let repeat = async {
        hold.reached.notified().await;
        let line = format!(
            "* {new_uid} FETCH (UID {new_uid} FLAGS () \
             ENVELOPE (NIL \"Forged\" NIL NIL NIL NIL NIL NIL NIL NIL) \
             BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 0 0 NIL NIL NIL NIL) \
             RFC822.SIZE 9)"
        );
        f.server.with(|s| {
            s.inject = vec![
                ("UID FETCH".into(), line.clone()),
                ("UID FETCH".into(), line),
            ];
        });
        hold.release.notify_one();
    };
    let (found, ()) = tokio::join!(search, repeat);
    let found = found.unwrap();
    let new: Vec<_> = found.hits.iter().filter(|h| h.uid == new_uid).collect();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].subject.as_deref(), Some("Plan B"));
    assert!(found.complete);
}

#[tokio::test]
async fn details_of_hits_that_are_not_downloaded_are_capped() {
    let f = setup(|_| {}).await;
    let to: Vec<String> = (0..40)
        .map(|n| format!("{}{n}@example.org", "r".repeat(400)))
        .collect();
    let raw = format!(
        "From: huge@example.org\r\nTo: {}\r\nSubject: Huge {}\r\n\
         Date: Mon, 3 Jun 2024 10:00:00 +0000\r\nMessage-ID: <huge@example.org>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n",
        to.join(", "),
        "s".repeat(5_000),
        "b".repeat(5_000)
    );
    let uid = f.server.add_raw("INBOX", raw.as_bytes());
    let mut q = f.query("huge");
    q.field = ServerSearchField::Subject;
    let found = f.find(q).await.unwrap();
    assert_eq!(found.hits.len(), 1);
    let hit = &found.hits[0];
    assert_eq!((hit.uid, hit.message), (uid, None));
    assert_eq!(
        hit.subject.as_ref().unwrap().chars().count(),
        HIT_SUBJECT_CHARS
    );
    assert_eq!(hit.to.len(), HIT_ADDRESSES);
    assert!(hit
        .to
        .iter()
        .all(|a| a.address.chars().count() == HIT_ADDRESS_CHARS));
    assert!(hit.snippet.as_ref().map_or(0, |s| s.chars().count()) <= HIT_SNIPPET_CHARS);
}

#[tokio::test]
async fn a_changed_uidvalidity_never_names_the_wrong_message() {
    let f = setup(|_| {}).await;
    let inbox = f.folder("INBOX").await;
    let new_uid = f.server.add("INBOX", &Spec::new("n@example.org", "Plan B"));
    let mut q = f.query("plan");
    q.folder = Some(inbox.id);

    // Changed between the search and the details: the stored hit (same
    // UIDVALIDITY as searched) stays, the other is left out.
    let hold = Hold::new("EXAMINE").after(1);
    f.server.with(|s| s.hold = Some(hold.clone()));
    let search = f.find(q.clone());
    let reset = async {
        hold.reached.notified().await;
        f.server.reset_uidvalidity("INBOX");
        hold.release.notify_one();
    };
    let (found, ()) = tokio::join!(search, reset);
    let found = found.unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].subject.as_deref(), Some("Plan"));
    assert!(found.hits[0].message.is_some());
    assert_eq!(found.hits[0].uidvalidity, 1000);
    assert!(found.more && !found.complete);
    assert!(found.hits.iter().all(|h| h.uid != new_uid));

    // The stored UIDVALIDITY is not the server's (1001 now, never synced):
    // nothing is named by a local message.
    let found = f.find(q).await.unwrap();
    assert_eq!(found.hits.len(), 2);
    assert!(found
        .hits
        .iter()
        .all(|h| h.message.is_none() && h.conversation.is_none() && h.uidvalidity == 1001));
    assert!(found.complete);
}

#[tokio::test]
async fn time_outs_in_the_details_or_a_later_folder_keep_what_was_found() {
    let f = setup(|_| {}).await;
    let inbox = f.folder("INBOX").await;
    let new_uid = f.server.add("INBOX", &Spec::new("n@example.org", "Plan B"));
    let short = ServerSearchCaps {
        folders: 25,
        folder_time: Duration::from_millis(500),
        total_time: Duration::from_secs(10),
    };

    // The details phase runs out of time: the downloaded hit stays.
    let mut q = f.query("plan");
    q.folder = Some(inbox.id);
    let hold = Hold::new("EXAMINE").after(1);
    f.server.with(|s| s.hold = Some(hold.clone()));
    let found = f.engine.search_server_within(q, short).await.unwrap();
    hold.release.notify_one();
    assert_eq!(
        found.folders[0].outcome,
        ServerFolderOutcome::Searched { matched: 2 }
    );
    let subjects: Vec<_> = found.hits.iter().map(|h| h.subject.clone()).collect();
    assert_eq!(subjects, vec![Some("Plan".to_owned())]);
    assert!(found.more && !found.complete);

    // A later folder runs out of time after INBOX was searched: INBOX's hits
    // are kept, the hit that is not downloaded read on a second sign-in.
    let logins = f.logins();
    let hold = Hold::new("UID SEARCH").after(1);
    f.server.with(|s| s.hold = Some(hold.clone()));
    let found = f
        .engine
        .search_server_within(f.query("plan"), short)
        .await
        .unwrap();
    hold.release.notify_one();
    assert_eq!(found.folders[0].folder, inbox.id);
    assert_eq!(
        found.folders[0].outcome,
        ServerFolderOutcome::Searched { matched: 2 }
    );
    // The second folder that is not empty (an empty one is not searched on
    // the server) timed out; every folder after it is not searched.
    let out = found
        .folders
        .iter()
        .position(|o| o.outcome == ServerFolderOutcome::TimedOut)
        .expect("a folder timed out");
    assert!(out >= 1);
    assert!(found.folders[1..out]
        .iter()
        .all(|o| o.outcome == ServerFolderOutcome::Searched { matched: 0 }));
    assert!(found.folders[out + 1..]
        .iter()
        .all(|o| o.outcome == ServerFolderOutcome::NotSearched));
    let new: Vec<_> = found.hits.iter().filter(|h| h.uid == new_uid).collect();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].subject.as_deref(), Some("Plan B"));
    assert_eq!(found.hits.len(), 2);
    assert!(!found.complete);
    assert_eq!(
        f.logins(),
        logins + 2,
        "the details came on a second sign-in"
    );
}

#[tokio::test]
async fn percent_star_and_tag_shaped_words_are_only_text() {
    let f = setup(|s| {
        s.add("INBOX", &Spec::new("p@example.org", "50% *star* A1 LOGOUT"));
    })
    .await;
    let mut q = f.query("50% *star* A1 LOGOUT");
    q.field = ServerSearchField::Subject;
    let found = f.find(q).await.unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(
        f.searches()[0],
        "UID SEARCH UNDELETED SUBJECT \"50%\" SUBJECT \"*star*\" SUBJECT \"A1\" SUBJECT \"LOGOUT\""
    );
    // The session went on after the search: its matches were read before
    // any LOGOUT reached the server.
    let commands = f.commands();
    let search = commands
        .iter()
        .position(|c| c.starts_with("UID SEARCH UNDELETED SUBJECT"))
        .unwrap();
    let fetch = commands
        .iter()
        .position(|c| c.ends_with("(UID FLAGS INTERNALDATE)"))
        .unwrap();
    assert!(search < fetch, "{commands:?}");
    assert!(
        !commands[..fetch].iter().any(|c| c.starts_with("LOGOUT")),
        "{commands:?}"
    );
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

/// A hit that is not downloaded opens after a short fetch (search.html D22):
/// stored as a sync stores it, read-only on the server, the same copy when
/// opened again; a changed folder or a gone message is refused, another
/// person's folder is not found.
#[tokio::test]
async fn a_hit_that_is_not_downloaded_opens_after_a_short_fetch() {
    let f = setup(|_| {}).await;
    let inbox = f.folder("INBOX").await;
    let new_uid = f.server.add("INBOX", &Spec::new("n@example.org", "Plan B"));
    let before = inbox.total_count;

    let opened = f
        .engine
        .open_server_hit(inbox.id, 1000, new_uid)
        .await
        .unwrap();
    let message = f.engine.message(opened.message).await.unwrap();
    assert_eq!(message.subject.as_deref(), Some("Plan B"));
    assert_eq!(message.conversation_id, opened.conversation);
    assert_eq!(f.folder("INBOX").await.total_count, before + 1);
    let commands = f.commands();
    assert!(commands.iter().any(|c| c.starts_with("EXAMINE")));
    assert!(
        !commands
            .iter()
            .any(|c| c.starts_with("SELECT") || c.starts_with("UID STORE")),
        "{commands:?}"
    );
    assert_eq!(f.server.flags("INBOX", new_uid), Some(Vec::new()));

    // Again: the stored copy, nothing asked of the server.
    let logins = f.logins();
    let again = f
        .engine
        .open_server_hit(inbox.id, 1000, new_uid)
        .await
        .unwrap();
    assert_eq!(again, opened);
    assert_eq!(f.logins(), logins);
    // The next sync keeps the one copy.
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.folder("INBOX").await.total_count, before + 1);

    // An old UIDVALIDITY, a gone message, another person's folder.
    let err = f
        .engine
        .open_server_hit(inbox.id, 999, new_uid)
        .await
        .unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::Refused);
    let err = f
        .engine
        .open_server_hit(inbox.id, 1000, 9_999)
        .await
        .unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::Refused);
    let logins = f.logins();
    let err = f
        .engine
        .open_server_hit(crate::model::FolderId(9_999), 1000, new_uid)
        .await
        .unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::NotFound);
    let hidden = f.engine.for_owner(OwnerId::new("someone-else").unwrap());
    let err = hidden
        .open_server_hit(inbox.id, 1000, new_uid)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(f.logins(), logins, "nothing was asked of the server");
}

/// The file names of mail stored before they were kept are filled in by
/// the next syncs, from `BODYSTRUCTURE` only (search.html D29), and the
/// server's message count is kept for the search's "of about N" (D20).
#[tokio::test]
async fn syncs_fill_in_attachment_names_and_keep_the_servers_count() {
    let f = setup(|s| {
        s.add(
            "INBOX",
            &Spec::new("c@example.org", "Contract").with_attachment(),
        );
    })
    .await;
    let inbox = f.folder("INBOX").await;
    let id = inbox.id;
    // As stored before migration 34: no names.
    let forgotten = f
        .engine
        .db_for_tests()
        .call(move |s| {
            s.forget_attachment_names(id)?;
            s.uids_missing_attachment_names(id, 10)
        })
        .await
        .unwrap();
    assert_eq!(forgotten.len(), 1);

    f.engine.sync_account(f.account.id).await.unwrap();
    let commands = f.commands();
    assert!(
        commands.iter().any(|c| c.contains("(UID BODYSTRUCTURE)")),
        "{commands:?}"
    );
    let (left, on_server) = f
        .engine
        .db_for_tests()
        .call(move |s| {
            Ok((
                s.uids_missing_attachment_names(id, 10)?,
                s.server_messages(id)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(left, Vec::<u32>::new());
    assert_eq!(on_server, Some(3));
    // Asked once: the next sync has nothing to fill in.
    f.server.with(|s| s.commands.clear());
    f.engine.sync_account(f.account.id).await.unwrap();
    assert!(!f
        .commands()
        .iter()
        .any(|c| c.contains("(UID BODYSTRUCTURE)")));
}
