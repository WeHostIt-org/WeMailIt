//! Engine tests for drafts saved on the server ([`crate::engine::drafts`]),
//! against the fake IMAP and SMTP servers. Above all: nothing but WeMailIt's own
//! verified copy is ever removed permanently, and never with a plain `EXPUNGE`.

use std::time::Duration;

use crate::compose::{Draft, DraftLink, OutgoingAttachment};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{
    DraftNote, DraftRemoval, DraftSaved, DraftsFolderChoice, Engine, EngineLimits, OldCopy, Scope,
};
use crate::error::{Error, ErrorCode};
use crate::imap::fake::{FakeConfig, FakeMessage, FakeServer, Hold, Spec};
use crate::imap::session::{Connector, DraftMarks};
use crate::model::{
    Account, DraftSentState, EmailAddress, FolderId, FolderRole, MessageId, Paging, SentCopy,
};
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::tls::TlsSource;

/// The fake server's Drafts folder (`\Drafts`, a modified UTF-7 name).
const DRAFTS: &str = "Entw&APw-rfe";

struct Fixture {
    imap: FakeServer,
    smtp: FakeSmtpServer,
    engine: Scope,
    account: Account,
}

async fn setup() -> Fixture {
    setup_with(FakeConfig::default()).await
}

async fn setup_with(imap_config: FakeConfig) -> Fixture {
    let password = imap_config.password.clone();
    let imap = FakeServer::start(imap_config).await;
    let smtp = FakeSmtpServer::start(FakeSmtpConfig::default()).await;
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        EngineLimits::default(),
    );
    let mut config = AccountConfig::mailcow("Ada Lovelace", "ada@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", smtp.port, TransportSecurity::None);
    let account = engine
        .add_account(config, Secret::from(password.as_str()))
        .await
        .unwrap();
    engine.sync_account(account.id).await.unwrap();
    Fixture {
        imap,
        smtp,
        engine,
        account,
    }
}

fn addr(address: &str) -> EmailAddress {
    EmailAddress {
        name: None,
        address: address.to_owned(),
    }
}

fn draft(text: &str) -> Draft {
    Draft {
        to: vec![addr("bob@example.org")],
        subject: "Plans".into(),
        text: text.into(),
        ..Draft::default()
    }
}

fn file(name: &str, data: &[u8]) -> OutgoingAttachment {
    OutgoingAttachment {
        filename: name.into(),
        content_type: "application/octet-stream".into(),
        data: data.to_vec(),
    }
}

/// The values of every `name:` header (unfolded) of a raw message.
fn header(raw: &[u8], name: &str) -> Vec<String> {
    let text = String::from_utf8_lossy(raw);
    let head = text.split("\r\n\r\n").next().unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    let mut matching = false;
    for line in head.split("\r\n") {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let (true, Some(last)) = (matching, out.last_mut()) {
                last.push(' ');
                last.push_str(line.trim());
            }
        } else if let Some((n, v)) = line.split_once(':') {
            matching = n.eq_ignore_ascii_case(name);
            if matching {
                out.push(v.trim().to_owned());
            }
        }
    }
    out
}

impl Fixture {
    fn messages(&self, mailbox: &str) -> Vec<FakeMessage> {
        self.imap.with(|s| {
            s.mailboxes
                .iter()
                .find(|m| m.name == mailbox)
                .map_or_default(|m| m.messages.clone())
        })
    }

    fn commands(&self) -> Vec<String> {
        self.imap.with(|s| s.commands.clone())
    }

    /// No plain `EXPUNGE` was ever sent (it would remove every message any
    /// program marked `\Deleted`).
    fn assert_no_plain_expunge(&self) {
        let plain: Vec<String> = self
            .commands()
            .into_iter()
            .filter(|c| c.to_ascii_uppercase().starts_with("EXPUNGE"))
            .collect();
        assert!(plain.is_empty(), "plain EXPUNGE sent: {plain:?}");
    }

    async fn save(&self, id: Option<&str>, draft: Draft) -> crate::Result<DraftSaved> {
        self.engine
            .save_draft(self.account.id, id.map(str::to_owned), draft, false)
            .await
    }

    /// Saves again, continuing `last`.
    async fn save_after(&self, last: &DraftSaved, mut draft: Draft) -> crate::Result<DraftSaved> {
        draft.saved_copy = Some(last.message_id);
        self.save(Some(&last.draft_id), draft).await
    }

    /// Saves again, continuing `last`, as the person asked (Ctrl+S).
    async fn save_after_manually(
        &self,
        last: &DraftSaved,
        mut draft: Draft,
    ) -> crate::Result<DraftSaved> {
        draft.saved_copy = Some(last.message_id);
        self.engine
            .save_draft(self.account.id, Some(last.draft_id.clone()), draft, true)
            .await
    }

    /// The rows of the Drafts folder list.
    async fn drafts_rows(&self) -> Vec<crate::model::DraftEntry> {
        let folder = self.folder(FolderRole::Drafts).await;
        self.engine
            .list_conversations(folder, Paging::first(50))
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|c| c.draft.expect("a Drafts row names its draft"))
            .collect()
    }

    /// The texts of the copies in the server's Drafts folder.
    fn draft_texts(&self) -> Vec<String> {
        self.messages(DRAFTS)
            .iter()
            .map(|m| {
                let raw = String::from_utf8_lossy(&m.raw).to_string();
                raw.split("\r\n\r\n")
                    .nth(1)
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            })
            .collect()
    }

    async fn folder(&self, role: FolderRole) -> FolderId {
        self.engine
            .list_folders(self.account.id)
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.role == Some(role))
            .unwrap()
            .id
    }
}

// ------------------------------------------------------------------ saving

#[tokio::test]
async fn a_first_save_appends_the_draft_with_its_own_headers() {
    let f = setup().await;
    let saved = f
        .save(
            None,
            Draft {
                to: Vec::new(),
                bcc: vec![addr("secret@example.org")],
                ..draft("First words")
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.revision, 1);
    assert_eq!(saved.old_copy, OldCopy::None);
    assert_eq!(saved.note, None);
    assert_eq!(saved.folder_id, f.folder(FolderRole::Drafts).await);
    let stored = f.engine.message(saved.message_id).await.unwrap();
    assert_eq!(stored.folder_id, saved.folder_id, "the new copy has its id");
    assert!(crate::imap::session::is_draft_id(&saved.draft_id));

    let drafts = f.messages(DRAFTS);
    assert_eq!(drafts.len(), 1);
    let copy = &drafts[0];
    assert!(copy.flags.iter().any(|f| f == "\\Draft"));
    assert!(copy.flags.iter().any(|f| f == "\\Seen"));
    assert_eq!(
        header(&copy.raw, "X-WeMailIt-Draft-Id"),
        vec![saved.draft_id.clone()]
    );
    assert_eq!(
        header(&copy.raw, "X-WeMailIt-Draft-Rev"),
        vec!["1".to_owned()]
    );
    // The person's own copy keeps the blind copies, like the Sent copy.
    assert_eq!(
        header(&copy.raw, "Bcc"),
        vec!["secret@example.org".to_owned()]
    );
    assert!(f
        .commands()
        .iter()
        .any(|c| c.starts_with(&format!("APPEND {DRAFTS}"))));
    // Nothing else was saved anywhere.
    assert!(f.messages("Sent").is_empty());
    assert_eq!(f.smtp.messages().len(), 0);
}

#[tokio::test]
async fn saving_again_removes_exactly_the_old_copy_with_uid_expunge() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let old_uid = f.messages(DRAFTS)[0].uid;
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.draft_id, first.draft_id);
    assert_eq!(second.revision, 2);
    assert_eq!(second.old_copy, OldCopy::Removed);
    let drafts = f.messages(DRAFTS);
    assert_eq!(drafts.len(), 1);
    assert_ne!(drafts[0].uid, old_uid);
    assert_eq!(
        header(&drafts[0].raw, "X-WeMailIt-Draft-Rev"),
        vec!["2".to_owned()]
    );
    let commands = f.commands();
    let append = commands
        .iter()
        .rposition(|c| c.starts_with("APPEND"))
        .unwrap();
    let expunge = commands
        .iter()
        .position(|c| *c == format!("UID EXPUNGE {old_uid}"))
        .expect("the old copy is expunged by its UID");
    assert!(append < expunge, "the new copy is saved first");
    f.assert_no_plain_expunge();
    // A third save goes on from the second.
    let third = f.save_after(&second, draft("three")).await.unwrap();
    assert_eq!(third.revision, 3);
    assert_eq!(f.messages(DRAFTS).len(), 1);
}

#[tokio::test]
async fn replace_is_used_when_the_server_offers_it() {
    let f = setup_with(FakeConfig {
        replace: true,
        ..FakeConfig::default()
    })
    .await;
    let first = f.save(None, draft("one")).await.unwrap();
    let old_uid = f.messages(DRAFTS)[0].uid;
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Replaced);
    assert_eq!(f.messages(DRAFTS).len(), 1);
    let commands = f.commands();
    assert!(commands
        .iter()
        .any(|c| *c == format!("UID REPLACE {old_uid} {DRAFTS}")));
    assert!(!commands.iter().any(|c| c.starts_with("UID EXPUNGE")));
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn nothing_but_the_verified_old_copy_is_ever_removed() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let ours = f.messages(DRAFTS)[0].clone();
    // Another program marked a message \Deleted and has not expunged it yet.
    let deleted = f
        .imap
        .add(DRAFTS, &Spec::new("other@example.org", "Theirs"));
    f.imap.set_flags(DRAFTS, deleted, &["\\Deleted", "\\Draft"]);
    // Another WeMailIt draft, and a message that copies our id in a second
    // header (only an exact, single header counts).
    let other_id = "0123456789abcdef0123456789abcdef";
    let other = f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <x1@example.org>\r\nX-WeMailIt-Draft-Id: {other_id}\r\nSubject: B\r\n\r\nb\r\n"
        )
        .as_bytes(),
    );
    let doubled = f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <x2@example.org>\r\nX-WeMailIt-Draft-Id: {id}\r\nX-WeMailIt-Draft-Id: {id}\r\n\
             Subject: C\r\n\r\nc\r\n",
            id = first.draft_id
        )
        .as_bytes(),
    );
    // A message in the Inbox with our draft id.
    let inbox = f.imap.add_raw(
        "INBOX",
        format!(
            "Message-ID: {}\r\nX-WeMailIt-Draft-Id: {}\r\nSubject: D\r\n\r\nd\r\n",
            header(&ours.raw, "Message-ID")[0],
            first.draft_id
        )
        .as_bytes(),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Removed);
    let uids: Vec<u32> = f.messages(DRAFTS).iter().map(|m| m.uid).collect();
    assert!(!uids.contains(&ours.uid), "our old copy is gone");
    for uid in [deleted, other, doubled] {
        assert!(uids.contains(&uid), "message {uid} was kept: {uids:?}");
    }
    assert_eq!(
        f.imap.flags(DRAFTS, deleted).unwrap(),
        vec!["\\Deleted".to_owned(), "\\Draft".to_owned()],
        "another program's mark is left alone"
    );
    assert!(f.imap.uids("INBOX").contains(&inbox));
    let expunges: Vec<String> = f
        .commands()
        .into_iter()
        .filter(|c| c.contains("EXPUNGE"))
        .collect();
    assert_eq!(expunges, vec![format!("UID EXPUNGE {}", ours.uid)]);
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn a_copy_changed_elsewhere_is_kept_and_this_one_becomes_a_new_draft() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let ours = f.messages(DRAFTS)[0].uid;
    // Another device saved the same draft: same id, its own Message-ID.
    let theirs = f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <other-device@example.org>\r\nX-WeMailIt-Draft-Id: {}\r\n\
             X-WeMailIt-Draft-Rev: 2\r\nSubject: Plans\r\n\r\nchanged there\r\n",
            first.draft_id
        )
        .as_bytes(),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.note, Some(DraftNote::NewerCopyElsewhere));
    assert_ne!(second.draft_id, first.draft_id);
    assert_eq!(second.revision, 1);
    assert_eq!(second.old_copy, OldCopy::None, "nothing was removed");
    let other = second.other_copy.expect("the other copy is named");
    assert_eq!(
        f.engine.message(other).await.unwrap().message_id_header,
        Some("other-device@example.org".to_owned())
    );
    let uids: Vec<u32> = f.messages(DRAFTS).iter().map(|m| m.uid).collect();
    assert!(uids.contains(&ours), "our copy is kept too");
    assert!(uids.contains(&theirs));
    assert_eq!(uids.len(), 3);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
    // All three are listed, one row each.
    assert_eq!(f.drafts_rows().await.len(), 3);
}

/// Two tabs (or devices) saving the same draft in turn: each save removes
/// only its own direct predecessor, never the other's newer copy, so the
/// newest text of each is always on the server.
#[tokio::test]
async fn two_sessions_saving_alternately_never_lose_the_newest_text() {
    let f = setup().await;
    // Tab A saves; tab B opens that copy and goes on from it.
    let a1 = f.save(None, draft("A1")).await.unwrap();
    let b1 = f.save_after(&a1, draft("B1")).await.unwrap();
    assert_eq!(b1.draft_id, a1.draft_id);
    assert_eq!(b1.old_copy, OldCopy::Removed);
    assert_eq!(f.draft_texts(), vec!["B1".to_owned()]);
    let expunges_before = f
        .commands()
        .iter()
        .filter(|c| c.contains("EXPUNGE"))
        .count();

    // Tab A, stale, saves on from A1 (gone): B1 is newer, so it is kept and
    // A's text becomes a draft of its own. Nothing is removed.
    let a2 = f.save_after(&a1, draft("A2")).await.unwrap();
    assert_eq!(a2.note, Some(DraftNote::NewerCopyElsewhere));
    assert_ne!(a2.draft_id, a1.draft_id);
    assert_eq!(a2.old_copy, OldCopy::None);
    assert_eq!(
        f.commands()
            .iter()
            .filter(|c| c.contains("EXPUNGE"))
            .count(),
        expunges_before,
        "the stale save removed nothing"
    );
    let mut texts = f.draft_texts();
    texts.sort();
    assert_eq!(texts, vec!["A2".to_owned(), "B1".to_owned()]);

    // B saves on from B1, A from A2: each replaces only its own.
    let b2 = f.save_after(&b1, draft("B2")).await.unwrap();
    assert_eq!(b2.note, None);
    assert_eq!(b2.old_copy, OldCopy::Removed);
    let a3 = f.save_after(&a2, draft("A3")).await.unwrap();
    assert_eq!(a3.note, None);
    assert_eq!(a3.old_copy, OldCopy::Removed);
    let mut texts = f.draft_texts();
    texts.sort();
    assert_eq!(texts, vec!["A3".to_owned(), "B2".to_owned()]);
    // B, stale again (naming B1, gone): B2 is kept.
    let b3 = f.save_after(&b1, draft("B3")).await.unwrap();
    assert_eq!(b3.note, Some(DraftNote::NewerCopyElsewhere));
    let mut texts = f.draft_texts();
    texts.sort();
    assert_eq!(
        texts,
        vec!["A3".to_owned(), "B2".to_owned(), "B3".to_owned()]
    );
    f.assert_no_plain_expunge();
}

/// A copy another program rewrote in place (same headers, other bytes) is
/// not this engine's any more: the fence finds its size changed and keeps
/// it.
#[tokio::test]
async fn a_copy_rewritten_with_the_same_headers_is_kept() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    f.imap.with(|s| {
        let mb = s.mailboxes.iter_mut().find(|m| m.name == DRAFTS).unwrap();
        let raw = &mut mb.messages[0].raw;
        let at = raw.len() - 2;
        raw.splice(at..at, b" and more".iter().copied());
    });
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Kept);
    assert_eq!(second.note, Some(DraftNote::NewerCopyElsewhere));
    assert_eq!(f.messages(DRAFTS).len(), 2);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
    assert!(!f.commands().iter().any(|c| c.contains("\\Deleted")));
}

#[tokio::test]
async fn a_copy_removed_elsewhere_is_noted_and_saved_again() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let uid = f.messages(DRAFTS)[0].uid;
    f.imap.expunge(DRAFTS, uid);
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.note, Some(DraftNote::RemovedElsewhere));
    assert_eq!(second.draft_id, first.draft_id);
    assert_eq!(f.messages(DRAFTS).len(), 1);
}

#[tokio::test]
async fn another_programs_draft_goes_to_trash_when_saved_here() {
    let f = setup().await;
    let foreign = f.imap.add_raw(
        DRAFTS,
        b"Message-ID: <thunder@example.org>\r\nFrom: ada@example.org\r\nTo: bob@example.org\r\n\
          Subject: Old plan\r\n\r\nwritten elsewhere\r\n",
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let drafts_folder = f.folder(FolderRole::Drafts).await;
    let page = f
        .engine
        .list_conversations(drafts_folder, Paging::first(10))
        .await
        .unwrap();
    let entry = page.items[0]
        .draft
        .clone()
        .expect("a Drafts row names its draft");
    assert_eq!(entry.to, vec![addr("bob@example.org")]);
    let opened = f.engine.open_draft(entry.message).await.unwrap();
    assert_eq!(opened.draft_id, None);
    assert_eq!(opened.subject, "Old plan");
    assert_eq!(opened.text.trim(), "written elsewhere");
    assert_eq!(opened.to, vec![addr("bob@example.org")]);
    assert!(opened.editable);
    let saved = f
        .save(
            None,
            Draft {
                saved_copy: Some(entry.message),
                ..draft("rewritten")
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.old_copy, OldCopy::MovedToTrash);
    assert!(!f.imap.uids(DRAFTS).contains(&foreign));
    assert_eq!(f.messages("Trash").len(), 1);
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
}

#[tokio::test]
async fn without_uidplus_the_old_copy_goes_to_trash() {
    let f = setup_with(FakeConfig {
        uidplus: false,
        ..FakeConfig::default()
    })
    .await;
    f.imap.with(|s| s.omit_appenduid = true);
    let first = f.save(None, draft("one")).await.unwrap();
    // Found by its Message-ID after the save.
    assert!(f.engine.message(first.message_id).await.is_ok());
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::MovedToTrash);
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert_eq!(f.messages("Trash").len(), 1);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
}

#[tokio::test]
async fn without_uidplus_or_move_both_copies_stay() {
    let f = setup_with(FakeConfig {
        uidplus: false,
        move_ext: false,
        ..FakeConfig::default()
    })
    .await;
    let first = f.save(None, draft("one")).await.unwrap();
    let mut last = first.clone();
    for (n, text) in ["two", "three", "four"].into_iter().enumerate() {
        let next = f.save_after(&last, draft(text)).await.unwrap();
        // The draft keeps its id: the copies left behind are recorded as
        // superseded, never taken for a change made elsewhere.
        assert_eq!(next.draft_id, first.draft_id, "save {}", n + 2);
        assert_eq!(next.note, None, "save {}", n + 2);
        assert_eq!(next.old_copy, OldCopy::Kept);
        assert_eq!(next.revision, u32::try_from(n).unwrap() + 2);
        last = next;
    }
    assert_eq!(
        f.messages(DRAFTS).len(),
        4,
        "every copy stays on the server"
    );
    // The list shows the newest only.
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message, last.message_id);
    // Superseded copies survive a sync, and are still not listed.
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.drafts_rows().await.len(), 1);
    let commands = f.commands();
    assert!(!commands.iter().any(|c| c.contains("EXPUNGE")));
    assert!(!commands.iter().any(|c| c.contains("\\Deleted")));
}

/// A save cut off after its `APPEND` leaves a copy on the server, recorded
/// as being written. It may hold text (or files) no other copy has, so the
/// next save that finds it treats it as a real copy: kept, listed, and the
/// draft changed elsewhere. It is never hidden.
#[tokio::test]
async fn a_copy_left_by_a_cut_off_save_is_kept_and_listed() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    f.imap.with(|s| s.drop_after = Some("APPEND".into()));
    assert!(f.save_after(&first, draft("two")).await.is_err());
    assert_eq!(f.messages(DRAFTS).len(), 2, "the predecessor stays");
    f.engine.sync_account(f.account.id).await.unwrap();
    let third = f.save_after(&first, draft("three")).await.unwrap();
    assert_eq!(third.note, Some(DraftNote::NewerCopyElsewhere));
    assert_ne!(third.draft_id, first.draft_id);
    assert_eq!(third.old_copy, OldCopy::None, "nothing was removed");
    let other = third.other_copy.expect("the cut-off copy is named");
    assert_eq!(f.engine.open_draft(other).await.unwrap().text.trim(), "two");
    let mut texts = f.draft_texts();
    texts.sort();
    assert_eq!(texts, vec!["one", "three", "two"]);
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 3, "every copy is listed: {rows:?}");
    assert!(rows.iter().any(|r| r.message == other));
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
}

/// A `UID REPLACE` that completed on the server but whose answer was lost:
/// the predecessor is gone and the new copy is recorded as being written.
/// The retry (naming the old copy) finds the new one and keeps it.
#[tokio::test]
async fn a_replace_whose_answer_was_lost_never_hides_the_new_copy() {
    let f = setup_with(FakeConfig {
        replace: true,
        ..FakeConfig::default()
    })
    .await;
    let first = f.save(None, draft("one")).await.unwrap();
    f.imap.with(|s| s.drop_after = Some("UID REPLACE".into()));
    assert!(f.save_after(&first, draft("two")).await.is_err());
    assert_eq!(f.draft_texts(), vec!["two"], "the server replaced it");
    let retry = f.save_after(&first, draft("three")).await.unwrap();
    assert_eq!(retry.note, Some(DraftNote::NewerCopyElsewhere));
    let mut texts = f.draft_texts();
    texts.sort();
    assert_eq!(texts, vec!["three", "two"]);
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.drafts_rows().await.len(), 2, "both are listed");
    f.assert_no_plain_expunge();
}

/// A save cut off before its `APPEND` leaves only a record: the next save
/// finds no such copy, forgets the record, and goes on as usual.
#[tokio::test]
async fn a_save_cut_off_before_its_append_leaves_nothing_behind() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    f.imap.with(|s| s.drop_before = Some("APPEND".into()));
    assert!(f.save_after(&first, draft("two")).await.is_err());
    assert_eq!(f.messages(DRAFTS).len(), 1);
    let third = f.save_after(&first, draft("three")).await.unwrap();
    assert_eq!(third.note, None);
    assert_eq!(third.draft_id, first.draft_id);
    assert_eq!(third.old_copy, OldCopy::Removed);
    assert_eq!(f.draft_texts(), vec!["three"]);
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    f.assert_no_plain_expunge();
}

// ------------------------------------------------------- sizes (the fence)

/// A server that stores messages with another size than they were sent
/// (other line endings, rewritten headers): the fence compares with the size
/// the server reported right after the save, so every save still replaces
/// its predecessor, without a conflict.
#[tokio::test]
async fn a_server_reporting_other_sizes_than_sent_still_replaces_each_save() {
    let f = setup().await;
    f.imap.with(|s| s.size_offset = 37);
    let mut last = f.save(None, draft("one")).await.unwrap();
    for text in ["two", "three", "four", "five"] {
        let next = f.save_after(&last, draft(text)).await.unwrap();
        assert_eq!(next.note, None, "{text}");
        assert_eq!(next.draft_id, last.draft_id, "{text}");
        assert_eq!(next.old_copy, OldCopy::Removed, "{text}");
        last = next;
    }
    assert_eq!(f.draft_texts(), vec!["five"]);
    assert_eq!(f.drafts_rows().await.len(), 1);
    f.assert_no_plain_expunge();
}

/// A server that reports no `RFC822.SIZE`: the fence fails safe. No copy is
/// removed for good; each predecessor is kept, recorded as superseded, so it
/// is neither listed nor a conflict, and saving goes on under one draft id.
#[tokio::test]
async fn a_server_reporting_no_size_keeps_every_copy_without_a_conflict() {
    let f = setup().await;
    f.imap.with(|s| s.omit_size = true);
    let first = f.save(None, draft("one")).await.unwrap();
    let mut last = first.clone();
    for text in ["two", "three", "four"] {
        let next = f.save_after(&last, draft(text)).await.unwrap();
        assert_eq!(next.note, None, "{text}");
        assert_eq!(next.draft_id, first.draft_id, "{text}");
        assert_eq!(next.old_copy, OldCopy::Kept, "{text}");
        last = next;
    }
    assert_eq!(f.messages(DRAFTS).len(), 4, "every copy stays");
    f.engine.sync_account(f.account.id).await.unwrap();
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].message, last.message_id);
    let commands = f.commands();
    assert!(!commands.iter().any(|c| c.contains("EXPUNGE")));
    assert!(!commands.iter().any(|c| c.contains("+FLAGS")));
    // Sizes come back: the next save is checked against none recorded, so
    // its predecessor is still kept; the one after that is removed.
    f.imap.with(|s| s.omit_size = false);
    let next = f.save_after(&last, draft("five")).await.unwrap();
    assert_eq!(next.old_copy, OldCopy::Kept);
    let after = f.save_after(&next, draft("six")).await.unwrap();
    assert_eq!(after.old_copy, OldCopy::Removed);
    assert_eq!(after.note, None);
}

/// A size recorded at the save but none reported at the removal: kept too.
#[tokio::test]
async fn a_size_missing_at_the_removal_keeps_the_copy() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    f.imap.with(|s| s.omit_size = true);
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Kept);
    assert_eq!(second.note, None);
    assert_eq!(f.messages(DRAFTS).len(), 2);
    assert_eq!(f.drafts_rows().await.len(), 1);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
}

// ------------------------------------------------- cut off between marks

/// A removal cut off between `\Deleted` and `UID EXPUNGE` (the connection
/// dropped) leaves the mark on the verified copy; the next sync passes the
/// fence again and finishes it.
#[tokio::test]
async fn a_removal_cut_off_after_its_mark_is_finished_at_the_next_sync() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let old = f.messages(DRAFTS)[0].uid;
    f.imap.with(|s| s.drop_after = Some("UID STORE".into()));
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Pending);
    assert!(
        f.imap
            .flags(DRAFTS, old)
            .unwrap()
            .iter()
            .any(|g| g == "\\Deleted"),
        "the cut-off left its mark"
    );
    assert_eq!(f.drafts_rows().await.len(), 1, "being removed: not listed");
    f.engine.sync_account(f.account.id).await.unwrap();
    assert!(!f.imap.uids(DRAFTS).contains(&old));
    assert_eq!(f.draft_texts(), vec!["two"]);
    let expunges: Vec<String> = f
        .commands()
        .into_iter()
        .filter(|c| c.contains("EXPUNGE"))
        .collect();
    assert_eq!(expunges, vec![format!("UID EXPUNGE {old}")]);
    f.assert_no_plain_expunge();
}

/// The same cut-off, but by the next sync the copy is to be kept (the server
/// no longer reports its size): the fence finds it by its headers and takes
/// the mark off, so no other program's expunge removes it.
#[tokio::test]
async fn a_mark_left_on_a_copy_now_kept_is_taken_off_at_the_next_sync() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let old = f.messages(DRAFTS)[0].uid;
    f.imap.with(|s| s.drop_after = Some("UID STORE".into()));
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Pending);
    f.imap.with(|s| s.omit_size = true);
    f.engine.sync_account(f.account.id).await.unwrap();
    assert!(f.imap.uids(DRAFTS).contains(&old), "kept");
    assert!(
        !f.imap
            .flags(DRAFTS, old)
            .unwrap()
            .iter()
            .any(|g| g == "\\Deleted"),
        "the mark is taken off"
    );
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
    // Kept as superseded: not listed, and no conflict for the next save.
    assert_eq!(f.drafts_rows().await.len(), 1);
    f.imap.with(|s| s.omit_size = false);
    let third = f.save_after(&second, draft("three")).await.unwrap();
    assert_eq!(third.note, None);
    assert_eq!(third.draft_id, first.draft_id);
}

/// When reading the folder again fails after the `APPEND`, the new copy is
/// read alone by its UID: the save still names it.
#[tokio::test]
async fn a_failed_refresh_still_names_the_new_copy() {
    let f = setup().await;
    // The first `UID FETCH` of a first save is the refresh after the
    // `APPEND` (nothing of the draft is in the folder before it).
    f.imap.with(|s| {
        s.fail
            .push(("UID FETCH".into(), "NO [SERVERBUG] try later".into()));
    });
    let saved = f.save(None, draft("one")).await.unwrap();
    let opened = f.engine.open_draft(saved.message_id).await.unwrap();
    assert_eq!(opened.draft_id.as_deref(), Some(saved.draft_id.as_str()));
    // And the next save goes on from it.
    let next = f.save_after(&saved, draft("two")).await.unwrap();
    assert_eq!(next.old_copy, OldCopy::Removed);
    assert_eq!(f.messages(DRAFTS).len(), 1);
}

#[tokio::test]
async fn a_failed_removal_clears_its_mark_and_is_tried_again_at_the_next_sync() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let old = f.messages(DRAFTS)[0].uid;
    f.imap.with(|s| {
        s.fail
            .push(("UID EXPUNGE".into(), "NO [SERVERBUG] try later".into()));
    });
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Pending);
    assert_eq!(f.messages(DRAFTS).len(), 2);
    assert!(
        !f.imap
            .flags(DRAFTS, old)
            .unwrap()
            .iter()
            .any(|f| f == "\\Deleted"),
        "the mark is taken off again"
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let left: Vec<u32> = f.messages(DRAFTS).iter().map(|m| m.uid).collect();
    assert_eq!(left.len(), 1);
    assert!(!left.contains(&old));
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn a_renumbered_folder_still_removes_only_the_copy_with_our_message_id() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    // Something else, then the server renumbers the folder.
    f.imap.add(DRAFTS, &Spec::new("keep@example.org", "Keep"));
    f.imap.reset_uidvalidity(DRAFTS);
    // The stored place of our copy is stale (new UIDVALIDITY): the save
    // finds the copy again by its own headers, in this session, and removes
    // that one only.
    let second = f.save_after(&first, draft("two")).await.unwrap();
    assert_eq!(second.old_copy, OldCopy::Removed);
    let drafts = f.messages(DRAFTS);
    assert_eq!(drafts.len(), 2);
    assert!(drafts
        .iter()
        .any(|m| header(&m.raw, "Message-ID") == vec!["<keep@example.org>".to_owned()]));
    assert!(drafts
        .iter()
        .any(|m| header(&m.raw, "X-WeMailIt-Draft-Rev") == vec!["2".to_owned()]));
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn a_full_mailbox_is_told_apart_and_nothing_is_removed() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    f.imap.with(|s| {
        s.fail
            .push(("APPEND".into(), "NO [OVERQUOTA] Quota exceeded".into()));
    });
    let err = f.save_after(&first, draft("two")).await.unwrap_err();
    assert_eq!(err, Error::MailboxFull);
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::ServerRejected);
    assert_eq!(mail.field, Some(crate::error::MAILBOX_FULL_FIELD));
    assert_eq!(f.messages(DRAFTS).len(), 1, "the saved copy stays");
}

#[tokio::test]
async fn a_read_only_drafts_folder_is_refused() {
    let f = setup().await;
    f.imap.with(|s| s.read_only.push(DRAFTS.into()));
    let err = f.save(None, draft("one")).await.unwrap_err();
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert!(f.messages(DRAFTS).is_empty());
}

// ------------------------------------------------------- the Drafts folder

#[tokio::test]
async fn without_a_drafts_folder_nothing_is_saved_until_one_is_made() {
    let f = setup_with(FakeConfig {
        create_special_use: true,
        ..FakeConfig::default()
    })
    .await;
    f.imap.remove_mailbox(DRAFTS);
    f.engine.sync_account(f.account.id).await.unwrap();
    let err = f.save(None, draft("one")).await.unwrap_err();
    assert_eq!(err, Error::DraftsFolderMissing);
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::Refused);
    assert_eq!(mail.field, Some(crate::error::DRAFTS_FOLDER_FIELD));
    assert!(
        !f.commands().iter().any(|c| c.starts_with("CREATE")),
        "never made silently"
    );
    let folder = f.engine.drafts_folder(f.account.id).await.unwrap();
    assert_eq!(folder.folder, None);

    let made = f
        .engine
        .set_drafts_folder(f.account.id, DraftsFolderChoice::Create)
        .await
        .unwrap();
    let made_folder = made.folder.expect("the new folder");
    assert_eq!(made_folder.name, "Drafts");
    assert!(f
        .commands()
        .iter()
        .any(|c| c.starts_with("CREATE") && c.contains("(USE (\\Drafts))")));
    let saved = f.save(None, draft("one")).await.unwrap();
    assert_eq!(saved.folder_id, made_folder.id);
    assert_eq!(f.messages("Drafts").len(), 1);
    // Asking again makes nothing more.
    let creates = f
        .commands()
        .iter()
        .filter(|c| c.starts_with("CREATE"))
        .count();
    f.engine
        .set_drafts_folder(f.account.id, DraftsFolderChoice::Create)
        .await
        .unwrap();
    assert_eq!(
        f.commands()
            .iter()
            .filter(|c| c.starts_with("CREATE"))
            .count(),
        creates
    );
}

#[tokio::test]
async fn a_folder_named_drafts_is_found_and_a_chosen_folder_wins() {
    let f = setup_with(FakeConfig {
        special_use: true,
        ..FakeConfig::default()
    })
    .await;
    f.imap.remove_mailbox(DRAFTS);
    // Not marked: found by its name.
    f.imap.add_mailbox("Drafts", None);
    f.engine.sync_account(f.account.id).await.unwrap();
    let found = f.engine.drafts_folder(f.account.id).await.unwrap();
    assert_eq!(
        found.folder.as_ref().map(|f| f.name.as_str()),
        Some("Drafts")
    );
    assert!(!found.chosen);

    f.imap.add_mailbox("Notes", None);
    f.imap.add_mailbox("Spam", Some("\\Junk"));
    f.imap.add_mailbox("Old", Some("\\Archive"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let notes = f
        .engine
        .list_folders(f.account.id)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.name == "Notes")
        .unwrap();
    let chosen = f
        .engine
        .set_drafts_folder(f.account.id, DraftsFolderChoice::Choose(notes.id))
        .await
        .unwrap();
    assert!(chosen.chosen);
    assert_eq!(chosen.folder.map(|f| f.id), Some(notes.id));
    f.save(None, draft("one")).await.unwrap();
    assert_eq!(f.messages("Notes").len(), 1);
    assert!(f.messages("Drafts").is_empty());

    // No folder with another special use holds drafts: real mail is there.
    for role in [
        FolderRole::Inbox,
        FolderRole::Sent,
        FolderRole::Trash,
        FolderRole::Junk,
        FolderRole::Archive,
    ] {
        let folder = f.folder(role).await;
        let err = f
            .engine
            .set_drafts_folder(f.account.id, DraftsFolderChoice::Choose(folder))
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::InvalidAction { .. }),
            "{role:?}: {err:?}"
        );
    }
    let still = f.engine.drafts_folder(f.account.id).await.unwrap();
    assert_eq!(still.folder.map(|f| f.id), Some(notes.id));
}

/// "Create Drafts Folder" never takes over a folder of that name with
/// another special use.
#[tokio::test]
async fn a_folder_named_drafts_with_another_use_is_never_taken() {
    let f = setup_with(FakeConfig {
        special_use: true,
        ..FakeConfig::default()
    })
    .await;
    f.imap.remove_mailbox(DRAFTS);
    f.imap.add_mailbox("Drafts", Some("\\Archive"));
    f.engine.sync_account(f.account.id).await.unwrap();
    // Not found as the Drafts folder by its name.
    let found = f.engine.drafts_folder(f.account.id).await.unwrap();
    assert_eq!(found.folder, None);
    let err = f
        .engine
        .set_drafts_folder(f.account.id, DraftsFolderChoice::Create)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert_eq!(
        f.engine.drafts_folder(f.account.id).await.unwrap().folder,
        None
    );
    let err = f.save(None, draft("one")).await.unwrap_err();
    assert_eq!(err, Error::DraftsFolderMissing);
    assert!(f.messages("Drafts").is_empty());
}

// ----------------------------------------------------------------- files

#[tokio::test]
#[allow(clippy::too_many_lines)] // one draft's files, save by save, then sent
async fn files_are_kept_from_the_saved_copy_in_order_and_sent_once() {
    let f = setup().await;
    let first = f
        .save(
            None,
            Draft {
                attachments: vec![file("a.bin", b"first file")],
                ..draft("one")
            },
        )
        .await
        .unwrap();
    assert_eq!(first.attachments.len(), 1);
    let second = f
        .save_after(
            &first,
            Draft {
                kept_attachments: vec![first.attachments[0].index],
                attachments: vec![file("b.bin", b"second file")],
                ..draft("two")
            },
        )
        .await
        .unwrap();
    let names: Vec<Option<String>> = second
        .attachments
        .iter()
        .map(|a| a.filename.clone())
        .collect();
    assert_eq!(names, vec![Some("a.bin".into()), Some("b.bin".into())]);
    // A file index the copy does not have: refused by its place, and
    // nothing is saved or removed (files never vanish).
    let appends = f
        .commands()
        .iter()
        .filter(|c| c.starts_with("APPEND"))
        .count();
    let err = f
        .save_after(
            &second,
            Draft {
                kept_attachments: vec![second.attachments[0].index, 7],
                ..draft("three")
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        Error::KeptFilesRefused {
            problems: vec![(1, crate::compose::ForwardProblem::NotFound)],
            copy_missing: false,
        }
    );
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::InvalidInput);
    assert_eq!(mail.field, Some(crate::error::KEPT_FILES_FIELD));
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert_eq!(
        f.commands()
            .iter()
            .filter(|c| c.starts_with("APPEND"))
            .count(),
        appends
    );
    // Kept files without a saved copy: a malformed request.
    let err = f
        .save(
            None,
            Draft {
                kept_attachments: vec![0],
                ..draft("x")
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::DraftNotSaved {
                field: "kept_attachments",
                ..
            }
        ),
        "{err:?}"
    );
    // The saved copy gone elsewhere while its files are kept: refused, each
    // file by its place, and nothing else of the folder touched.
    let uid = f.messages(DRAFTS)[0].uid;
    f.imap.expunge(DRAFTS, uid);
    f.engine.sync_account(f.account.id).await.unwrap();
    let err = f
        .save_after(
            &second,
            Draft {
                kept_attachments: vec![0, 1],
                ..draft("four")
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        Error::KeptFilesRefused {
            problems: vec![
                (0, crate::compose::ForwardProblem::NotFound),
                (1, crate::compose::ForwardProblem::NotFound)
            ],
            copy_missing: true,
        }
    );
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::NotFound);
    assert_eq!(mail.field, Some(crate::error::SAVED_COPY_FIELD));
    assert_eq!(mail.forward.len(), 2);
    assert!(f.messages(DRAFTS).is_empty());
}

/// A send naming kept files the saved draft no longer has sends nothing and
/// removes nothing.
#[tokio::test]
async fn a_send_with_missing_kept_files_sends_and_removes_nothing() {
    let f = setup().await;
    let saved = f
        .save(
            None,
            Draft {
                attachments: vec![file("a.bin", b"kept file")],
                ..draft("ready")
            },
        )
        .await
        .unwrap();
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                kept_attachments: vec![4],
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::KeptFilesRefused {
                copy_missing: false,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(f.smtp.messages().len(), 0);
    assert_eq!(f.messages(DRAFTS).len(), 1);
    // The saved draft gone: every kept file is missing.
    let uid = f.messages(DRAFTS)[0].uid;
    f.imap.expunge(DRAFTS, uid);
    f.engine.sync_account(f.account.id).await.unwrap();
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                kept_attachments: vec![0],
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::KeptFilesRefused {
                copy_missing: true,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(f.smtp.messages().len(), 0);
}

#[tokio::test]
async fn a_forward_draft_copies_the_originals_files_at_its_first_save() {
    let f = setup().await;
    f.imap.add(
        "INBOX",
        &Spec::new("orig@example.org", "Report").with_attachment(),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder(FolderRole::Inbox).await;
    let page = f
        .engine
        .list_conversations(inbox, Paging::first(10))
        .await
        .unwrap();
    let original = f
        .engine
        .conversation(page.items[0].id)
        .await
        .unwrap()
        .messages[0]
        .id;
    let saved = f
        .save(
            None,
            Draft {
                link: Some(DraftLink::Forward(original)),
                forward_attachments: vec![0],
                ..draft("see below")
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.attachments.len(), 1);
    let copy = &f.messages(DRAFTS)[0];
    assert_eq!(
        header(&copy.raw, "X-Forwarded-Message-Id"),
        vec!["<orig@example.org>".to_owned()]
    );
    let opened = f.engine.open_draft(saved.message_id).await.unwrap();
    let link = opened.link.expect("the forward's original");
    assert_eq!(link.message_id_header, "orig@example.org");
    assert_eq!(link.message, Some(original));
    assert_eq!(opened.attachments.len(), 1);
}

// ------------------------------------------------------------------ sending

#[tokio::test]
async fn sending_removes_the_draft_only_after_the_sent_copy_is_saved() {
    let f = setup().await;
    let saved = f
        .save(
            None,
            Draft {
                attachments: vec![file("a.bin", b"kept file")],
                ..draft("ready")
            },
        )
        .await
        .unwrap();
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                kept_attachments: vec![saved.attachments[0].index],
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap();
    let (copy, removal) = outcome.sent_copy.into_parts();
    assert!(matches!(copy.outcome().await, SentCopy::Saved { .. }));
    assert_eq!(
        removal.expect("the draft's fate is told").outcome().await,
        DraftRemoval::Removed
    );
    assert!(f.messages(DRAFTS).is_empty());
    let sent = f.messages("Sent");
    assert_eq!(sent.len(), 1);
    // The sent message is made afresh: no draft headers, its own Message-ID,
    // the kept file in it.
    let raw = &sent[0].raw;
    assert_eq!(header(raw, "X-WeMailIt-Draft-Id").len(), 0);
    assert!(String::from_utf8_lossy(raw).contains("a.bin"));
    let submitted = f.smtp.messages();
    assert_eq!(submitted.len(), 1);
    assert!(!String::from_utf8_lossy(&submitted[0].data).contains("X-WeMailIt"));
    let commands = f.commands();
    let sent_append = commands.iter().position(|c| *c == "APPEND Sent").unwrap();
    let expunge = commands
        .iter()
        .position(|c| c.starts_with("UID EXPUNGE"))
        .unwrap();
    assert!(sent_append < expunge);
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn the_draft_stays_when_the_sent_copy_is_not_saved() {
    let f = setup().await;
    let saved = f.save(None, draft("ready")).await.unwrap();
    f.imap.with(|s| s.fail_append = true);
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap();
    let (copy, removal) = outcome.sent_copy.into_parts();
    assert!(matches!(copy.outcome().await, SentCopy::Failed { .. }));
    assert_eq!(
        removal.expect("the draft's fate is told").outcome().await,
        DraftRemoval::KeptHere
    );
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
    // The Drafts list tells why it is still there ("Sent · Kept Here").
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message, saved.message_id);
    assert_eq!(rows[0].sent, Some(DraftSentState::KeptHere));
}

#[tokio::test]
async fn a_sent_draft_not_removed_yet_is_listed_as_removing_until_the_next_sync() {
    let f = setup().await;
    let saved = f.save(None, draft("ready")).await.unwrap();
    f.imap.with(|s| {
        s.fail
            .push(("UID EXPUNGE".into(), "NO [SERVERBUG] try later".into()));
    });
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap();
    let (copy, removal) = outcome.sent_copy.into_parts();
    assert!(matches!(copy.outcome().await, SentCopy::Saved { .. }));
    assert_eq!(removal.unwrap().outcome().await, DraftRemoval::Removing);
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].sent, Some(DraftSentState::Removing));
    f.engine.sync_account(f.account.id).await.unwrap();
    assert!(f.messages(DRAFTS).is_empty());
    assert_eq!(f.drafts_rows().await.len(), 0, "no row is left");
    f.assert_no_plain_expunge();
}

/// A stored UID that no longer leads to the sent draft does not strand it:
/// it is found again by its draft id (and checked) and removed.
#[tokio::test]
async fn a_wrong_stored_uid_does_not_strand_a_sent_draft() {
    let f = setup().await;
    let saved = f.save(None, draft("ready")).await.unwrap();
    f.engine
        .misplace_draft_copy_for_tests(f.account.id, &saved.draft_id, 9_999)
        .await;
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap();
    let (copy, removal) = outcome.sent_copy.into_parts();
    assert!(matches!(copy.outcome().await, SentCopy::Saved { .. }));
    assert_eq!(removal.unwrap().outcome().await, DraftRemoval::Removed);
    assert!(f.messages(DRAFTS).is_empty());
    f.assert_no_plain_expunge();
}

/// A send names the draft by its copy **and** its draft id: a copy of
/// another draft, or no id for a copy WeMailIt wrote, reads like a missing
/// draft, and nothing is sent or removed.
#[tokio::test]
async fn a_send_must_name_the_drafts_own_id() {
    let f = setup().await;
    let saved = f.save(None, draft("ready")).await.unwrap();
    let other = f.save(None, draft("another draft")).await.unwrap();
    for wrong in [
        None,
        Some(other.draft_id.clone()),
        Some("not a draft id".to_owned()),
    ] {
        let err = f
            .engine
            .send_message(
                f.account.id,
                Draft {
                    saved_copy: Some(saved.message_id),
                    saved_draft_id: wrong.clone(),
                    ..draft("ready")
                },
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotFound { .. }), "{wrong:?}: {err:?}");
        // With files kept: refused like a missing copy, each by its place.
        let err = f
            .engine
            .send_message(
                f.account.id,
                Draft {
                    saved_copy: Some(saved.message_id),
                    saved_draft_id: wrong.clone(),
                    kept_attachments: vec![0],
                    ..draft("ready")
                },
                None,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::KeptFilesRefused {
                    copy_missing: true,
                    ..
                }
            ),
            "{wrong:?}: {err:?}"
        );
    }
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");
    assert_eq!(f.messages(DRAFTS).len(), 2, "nothing was removed");
    // The right pair: sent, and that draft (only) removed.
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap();
    let (_, removal) = outcome.sent_copy.into_parts();
    assert_eq!(removal.unwrap().outcome().await, DraftRemoval::Removed);
    assert_eq!(f.draft_texts(), vec!["another draft"]);
    f.assert_no_plain_expunge();
}

/// A draft of another program has no WeMailIt id: it is sent from with
/// none, and goes to Trash afterwards (never further).
#[tokio::test]
async fn another_programs_draft_is_sent_from_without_an_id() {
    let f = setup().await;
    f.imap.add_raw(
        DRAFTS,
        b"Message-ID: <thunder@example.org>\r\nFrom: ada@example.org\r\nTo: bob@example.org\r\n\
          Subject: Old plan\r\n\r\nwritten elsewhere\r\n",
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let entry = f.drafts_rows().await[0].clone();
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(entry.message),
                saved_draft_id: None,
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap();
    let (_, removal) = outcome.sent_copy.into_parts();
    assert_eq!(removal.unwrap().outcome().await, DraftRemoval::Removed);
    assert!(f.messages(DRAFTS).is_empty());
    assert_eq!(f.messages("Trash").len(), 1);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
}

/// Another tab saved over the draft while its message was being sent: the
/// copy sent from is gone, nothing will be removed, and the send says so
/// (not "removing").
#[tokio::test]
async fn a_draft_replaced_while_sending_is_not_reported_as_removing() {
    let f = setup().await;
    let saved = f.save(None, draft("ready")).await.unwrap();
    let hold = Hold::new("APPEND");
    f.imap.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let account = f.account.id;
    let (copy, id) = (saved.message_id, saved.draft_id.clone());
    let sending = tokio::spawn(async move {
        let outcome = engine
            .send_message(
                account,
                Draft {
                    saved_copy: Some(copy),
                    saved_draft_id: Some(id),
                    ..draft("ready")
                },
                None,
            )
            .await
            .unwrap();
        let (copy, removal) = outcome.sent_copy.into_parts();
        (copy.outcome().await, removal.unwrap().outcome().await)
    });
    // The Sent copy is being saved: meanwhile the draft is replaced.
    hold.reached.notified().await;
    let uid = f.messages(DRAFTS)[0].uid;
    f.imap.expunge(DRAFTS, uid);
    f.engine.forget_message_for_tests(saved.message_id).await;
    hold.release.notify_one();
    let (copy, removal) = sending.await.unwrap();
    assert!(matches!(copy, SentCopy::Saved { .. }), "{copy:?}");
    assert_eq!(removal, DraftRemoval::NotRemoved);
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
    assert!(f
        .drafts_rows()
        .await
        .iter()
        .all(|r| r.sent != Some(DraftSentState::Removing)));
}

#[tokio::test]
async fn a_send_naming_a_message_outside_drafts_sends_nothing() {
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("in@example.org", "Hello"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder(FolderRole::Inbox).await;
    let page = f
        .engine
        .list_conversations(inbox, Paging::first(10))
        .await
        .unwrap();
    let message = f
        .engine
        .conversation(page.items[0].id)
        .await
        .unwrap()
        .messages[0]
        .id;
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(message),
                ..draft("x")
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
    assert_eq!(f.smtp.messages().len(), 0);
    // And it cannot be opened as a draft, or saved over: it is no saved
    // copy, so the draft is saved on its own and the message left alone.
    assert!(matches!(
        f.engine.open_draft(message).await.unwrap_err(),
        Error::NotFound { .. }
    ));
    let saved = f
        .save(
            None,
            Draft {
                saved_copy: Some(message),
                ..draft("x")
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.note, Some(DraftNote::RemovedElsewhere));
    assert_eq!(saved.old_copy, OldCopy::None);
    assert_eq!(f.imap.uids("INBOX").len(), 1);
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert!(f.messages("Trash").is_empty());
    // With its files kept, it is refused like a missing copy.
    let err = f
        .save(
            None,
            Draft {
                saved_copy: Some(message),
                kept_attachments: vec![0],
                ..draft("x")
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::KeptFilesRefused {
                copy_missing: true,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(f.imap.uids("INBOX").len(), 1);
}

// ------------------------------------------------------------------ limits

#[tokio::test]
async fn one_save_per_draft_at_a_time() {
    let f = setup().await;
    let first = f.save(None, draft("one")).await.unwrap();
    let hold = Hold::new("APPEND");
    f.imap.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let account = f.account.id;
    let (id, copy) = (first.draft_id.clone(), Some(first.message_id));
    let running = tokio::spawn(async move {
        engine
            .save_draft(
                account,
                Some(id),
                Draft {
                    saved_copy: copy,
                    ..draft("two")
                },
                false,
            )
            .await
    });
    hold.reached.notified().await;
    let err = f.save_after(&first, draft("three")).await.unwrap_err();
    assert!(matches!(err, Error::Busy(_)), "{err:?}");
    hold.release.notify_one();
    running.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_large_draft_is_saved_at_most_every_two_minutes() {
    let f = setup().await;
    let big = vec![b'x'; crate::engine::LARGE_DRAFT + 1];
    let first = f
        .save(
            None,
            Draft {
                attachments: vec![file("big.bin", &big)],
                ..draft("big")
            },
        )
        .await
        .unwrap();
    let err = f
        .save_after(
            &first,
            Draft {
                attachments: vec![file("big.bin", &big)],
                ..draft("big again")
            },
        )
        .await
        .unwrap_err();
    let Error::DraftPaced {
        retry_after,
        manual: false,
    } = err
    else {
        panic!("{err:?}");
    };
    assert!(retry_after > Duration::from_secs(100), "{retry_after:?}");
    assert!(retry_after <= crate::engine::LARGE_DRAFT_INTERVAL);
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::Busy);
    assert_eq!(mail.field, Some(crate::error::DRAFT_PACE_FIELD));
    assert!(mail.retry_after.is_some_and(|s| (100..=120).contains(&s)));
    // Kept files count: keeping the big file with a small text is large.
    let err = f
        .save_after(
            &first,
            Draft {
                kept_attachments: vec![first.attachments[0].index],
                ..draft("small text")
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::DraftPaced { .. }), "{err:?}");
    // A save the person asked for is never held back.
    let manual = f
        .save_after_manually(
            &first,
            Draft {
                kept_attachments: vec![first.attachments[0].index],
                ..draft("saved now")
            },
        )
        .await
        .unwrap();
    // A small one is not held back.
    f.save_after(&manual, draft("small")).await.unwrap();
}

/// Saves the person asked for bypass the two-minute pace, but a large draft
/// can be saved that way at most every ten seconds: a client that says
/// "manual" on every save cannot upload it continuously.
#[tokio::test]
async fn manual_saves_of_a_large_draft_have_a_short_pace_of_their_own() {
    let f = setup().await;
    let big = vec![b'x'; crate::engine::LARGE_DRAFT + 1];
    let large = |text: &str| Draft {
        attachments: vec![file("big.bin", &big)],
        ..draft(text)
    };
    let first = f
        .engine
        .save_draft(f.account.id, None, large("one"), true)
        .await
        .unwrap();
    let appends = f
        .commands()
        .iter()
        .filter(|c| c.starts_with("APPEND"))
        .count();
    let err = f
        .save_after_manually(&first, large("two"))
        .await
        .unwrap_err();
    let Error::DraftPaced {
        retry_after,
        manual: true,
    } = err
    else {
        panic!("{err:?}");
    };
    assert!(retry_after <= crate::engine::MANUAL_LARGE_DRAFT_INTERVAL);
    assert!(retry_after > Duration::from_secs(5), "{retry_after:?}");
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::Busy);
    assert_eq!(mail.field, Some(crate::error::DRAFT_MANUAL_PACE_FIELD));
    assert!(mail.retry_after.is_some_and(|s| (1..=10).contains(&s)));
    // Keeping the big file is large too.
    let err = f
        .save_after_manually(
            &first,
            Draft {
                kept_attachments: vec![first.attachments[0].index],
                ..draft("kept")
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::DraftPaced { manual: true, .. }),
        "{err:?}"
    );
    assert_eq!(
        f.commands()
            .iter()
            .filter(|c| c.starts_with("APPEND"))
            .count(),
        appends,
        "nothing was uploaded again"
    );
    // A small draft saved by hand is never held back.
    f.save_after_manually(&first, draft("small")).await.unwrap();
}

/// Leaving the draft id out (or making one up) does not escape the pace: a
/// draft not known yet is paced by its account.
#[tokio::test]
async fn a_large_draft_without_its_id_is_paced_by_its_account() {
    let f = setup().await;
    let big = vec![b'x'; crate::engine::LARGE_DRAFT + 1];
    let large = || Draft {
        attachments: vec![file("big.bin", &big)],
        ..draft("big")
    };
    f.save(None, large()).await.unwrap();
    let err = f.save(None, large()).await.unwrap_err();
    assert!(matches!(err, Error::DraftPaced { .. }), "{err:?}");
    let made_up = "0123456789abcdef0123456789abcdef";
    let err = f.save(Some(made_up), large()).await.unwrap_err();
    assert!(matches!(err, Error::DraftPaced { .. }), "{err:?}");
    assert_eq!(f.messages(DRAFTS).len(), 1);
}

#[tokio::test]
async fn hostile_input_is_refused_before_the_server_is_asked() {
    let f = setup().await;
    let before = f.commands().len();
    for bad in [
        "",
        "ABCDEF0123456789ABCDEF0123456789",
        "0123",
        "\"x\r\nA1 EXPUNGE",
    ] {
        let err = f.save(Some(bad), draft("x")).await.unwrap_err();
        assert!(
            matches!(
                err,
                Error::DraftNotSaved {
                    field: "draft_id",
                    ..
                }
            ),
            "{bad:?}: {err:?}"
        );
    }
    let err = f
        .save(
            None,
            Draft {
                subject: "Hi\r\nBcc: evil@example.org".into(),
                ..draft("x")
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::DraftNotSaved { .. } | Error::InvalidDraft { .. }
        ),
        "{err:?}"
    );
    let err = f
        .save(
            None,
            Draft {
                saved_copy: Some(MessageId(999_999)),
                kept_attachments: vec![0],
                ..draft("x")
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::KeptFilesRefused {
                copy_missing: true,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(f.commands().len(), before, "no command was sent");
    assert!(f.messages(DRAFTS).is_empty());
}

// ------------------------------------------------------------- From change

/// A second account of the same person, on its own fake server.
async fn second_account(f: &Fixture) -> (FakeServer, Account) {
    let fake = FakeConfig {
        user: "ada@example.net".into(),
        ..FakeConfig::default()
    };
    let password = fake.password.clone();
    let imap = FakeServer::start(fake).await;
    let mut config = AccountConfig::mailcow("Ada Lovelace", "ada@example.net", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", f.smtp.port, TransportSecurity::None);

    let account = f
        .engine
        .add_account(config, Secret::from(password.as_str()))
        .await
        .unwrap();
    f.engine.sync_account(account.id).await.unwrap();
    (imap, account)
}

/// Changing From moves the draft: saved in the new account first, then its
/// copy in the old account removed, when it is still the only copy there.
#[tokio::test]
async fn a_from_change_moves_the_draft_to_the_new_account() {
    let f = setup().await;
    let (other_imap, other) = second_account(&f).await;
    let first = f.save(None, draft("one")).await.unwrap();
    let moved = f
        .engine
        .save_draft(
            other.id,
            Some(first.draft_id.clone()),
            Draft {
                saved_copy: Some(first.message_id),
                ..draft("two")
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(moved.draft_id, first.draft_id);
    assert_eq!(moved.note, None);
    assert_eq!(moved.old_copy, OldCopy::Removed);
    assert!(f.messages(DRAFTS).is_empty(), "gone from the old account");
    let there = other_imap.with(|s| {
        s.mailboxes
            .iter()
            .find(|m| m.name == DRAFTS)
            .map_or(0, |m| m.messages.len())
    });
    assert_eq!(there, 1);
    f.assert_no_plain_expunge();
}

/// The draft changed in the old account too (another device saved it
/// there): both copies are kept and the save says so.
#[tokio::test]
async fn a_from_change_keeps_a_copy_changed_in_the_old_account() {
    let f = setup().await;
    let (_other_imap, other) = second_account(&f).await;
    let first = f.save(None, draft("one")).await.unwrap();
    f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <other-device@example.org>\r\nX-WeMailIt-Draft-Id: {}\r\n\
             X-WeMailIt-Draft-Rev: 2\r\nSubject: Plans\r\n\r\nchanged there\r\n",
            first.draft_id
        )
        .as_bytes(),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let moved = f
        .engine
        .save_draft(
            other.id,
            Some(first.draft_id.clone()),
            Draft {
                saved_copy: Some(first.message_id),
                ..draft("two")
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(moved.note, Some(DraftNote::NewerCopyElsewhere));
    assert_eq!(moved.old_copy, OldCopy::Kept);
    assert_eq!(f.messages(DRAFTS).len(), 2, "both kept in the old account");
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
}

/// A From change whose removal in the old account failed is tried again at
/// that account's next sync, with the same "only live copy there" check: a
/// copy another device saved there since keeps both.
#[tokio::test]
async fn a_from_change_retried_at_the_next_sync_keeps_a_copy_changed_there() {
    let f = setup().await;
    let (_other_imap, other) = second_account(&f).await;
    let first = f.save(None, draft("one")).await.unwrap();
    // The old account's server drops the connection at the retirement.
    f.imap.with(|s| s.drop_before = Some("SELECT".into()));
    let moved = f
        .engine
        .save_draft(
            other.id,
            Some(first.draft_id.clone()),
            Draft {
                saved_copy: Some(first.message_id),
                ..draft("two")
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(moved.old_copy, OldCopy::Pending);
    assert_eq!(f.messages(DRAFTS).len(), 1, "not removed yet");
    // Another device saves the draft in the old account meanwhile.
    f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <other-device@example.org>\r\nX-WeMailIt-Draft-Id: {}\r\n\
             X-WeMailIt-Draft-Rev: 2\r\nSubject: Plans\r\n\r\nchanged there\r\n",
            first.draft_id
        )
        .as_bytes(),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.messages(DRAFTS).len(), 2, "both kept in the old account");
    assert!(!f.commands().iter().any(|c| c.contains("EXPUNGE")));
    assert!(!f.commands().iter().any(|c| c.contains("+FLAGS")));
    // Without the other copy, the retry removes it as before.
    let g = setup().await;
    let (_other_imap, other) = second_account(&g).await;
    let first = g.save(None, draft("one")).await.unwrap();
    g.imap.with(|s| s.drop_before = Some("SELECT".into()));
    let moved = g
        .engine
        .save_draft(
            other.id,
            Some(first.draft_id.clone()),
            Draft {
                saved_copy: Some(first.message_id),
                ..draft("two")
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(moved.old_copy, OldCopy::Pending);
    g.engine.sync_account(g.account.id).await.unwrap();
    assert!(g.messages(DRAFTS).is_empty(), "removed at the retry");
    g.assert_no_plain_expunge();
}

// ---------------------------------------------------------------- listing

/// The Drafts folder lists one row per draft: two drafts replying to the
/// same message are two rows, each opening its own draft.
#[tokio::test]
async fn two_drafts_of_one_conversation_are_two_rows() {
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("in@example.org", "Hello"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder(FolderRole::Inbox).await;
    let page = f
        .engine
        .list_conversations(inbox, Paging::first(10))
        .await
        .unwrap();
    let original = f
        .engine
        .conversation(page.items[0].id)
        .await
        .unwrap()
        .messages[0]
        .id;
    let reply = |text: &str| Draft {
        link: Some(DraftLink::Reply(original)),
        ..draft(text)
    };
    let one = f.save(None, reply("first reply")).await.unwrap();
    let two = f.save(None, reply("second reply")).await.unwrap();
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let mut listed: Vec<MessageId> = rows.iter().map(|r| r.message).collect();
    listed.sort_by_key(|m| m.0);
    let mut expected = vec![one.message_id, two.message_id];
    expected.sort_by_key(|m| m.0);
    assert_eq!(listed, expected);
    for row in rows {
        let opened = f.engine.open_draft(row.message).await.unwrap();
        assert!(opened.text.contains("reply"));
    }
}

// ------------------------------------------------- round two: choosing a copy

/// A draft changed on another device, then saved here: the copies are this
/// composer's first copy (`older`, of the other draft), the other device's
/// copy (`other`) and this composer's new draft (`mine`).
struct Conflict {
    first: DraftSaved,
    mine: DraftSaved,
    other: MessageId,
    older_uid: u32,
    other_uid: u32,
}

impl Fixture {
    async fn conflict(&self) -> Conflict {
        let first = self.save(None, draft("one")).await.unwrap();
        let older_uid = self.messages(DRAFTS)[0].uid;
        let other_uid = self.imap.add_raw(
            DRAFTS,
            format!(
                "Message-ID: <other-device@example.org>\r\nX-WeMailIt-Draft-Id: {}\r\n\
                 X-WeMailIt-Draft-Rev: 2\r\nSubject: Plans\r\n\r\nchanged there\r\n",
                first.draft_id
            )
            .as_bytes(),
        );
        self.engine.sync_account(self.account.id).await.unwrap();
        let mine = self.save_after(&first, draft("two")).await.unwrap();
        assert_eq!(mine.note, Some(DraftNote::NewerCopyElsewhere));
        let other = mine.other_copy.expect("the other copy is named");
        assert_eq!(self.messages(DRAFTS).len(), 3);
        Conflict {
            first,
            mine,
            other,
            older_uid,
            other_uid,
        }
    }

    async fn choose(
        &self,
        c: &Conflict,
        other: MessageId,
        keep: crate::DraftKeep,
    ) -> crate::Result<crate::DraftChosen> {
        self.engine
            .choose_draft_copy(crate::DraftChoice {
                mine: c.mine.message_id,
                draft_id: c.mine.draft_id.clone(),
                other,
                keep,
            })
            .await
    }

    fn expunges(&self) -> Vec<String> {
        self.commands()
            .into_iter()
            .filter(|c| c.contains("EXPUNGE"))
            .collect()
    }
}

#[tokio::test]
async fn keep_my_copy_moves_the_other_copy_and_the_older_one_to_trash() {
    let f = setup().await;
    let c = f.conflict().await;
    let mine_uid = f.messages(DRAFTS).iter().map(|m| m.uid).max().unwrap();
    let chosen = f.choose(&c, c.other, crate::DraftKeep::Mine).await.unwrap();
    assert_eq!(chosen.outcome, crate::ChoiceOutcome::Done);
    assert_eq!(chosen.kept, Some(c.mine.message_id));
    assert_eq!(chosen.trash_folder, Some(f.folder(FolderRole::Trash).await));
    assert_eq!(chosen.trashed.len(), 2, "{chosen:?}");
    assert_eq!(
        chosen.trashed[0].message, c.other,
        "the copy not kept first"
    );
    assert!(chosen.trashed.iter().all(|t| t.in_trash.is_some()));
    // One draft is left, this one; both others are in Trash, not removed.
    assert_eq!(f.imap.uids(DRAFTS), vec![mine_uid]);
    assert_eq!(f.messages("Trash").len(), 2);
    let moved: Vec<String> = f
        .commands()
        .into_iter()
        .filter(|c| c.starts_with("UID MOVE"))
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!(moved[0].contains(&c.other_uid.to_string()));
    assert!(moved[0].contains(&c.older_uid.to_string()));
    assert!(f.expunges().is_empty(), "{:?}", f.expunges());
    assert_eq!(f.drafts_rows().await.len(), 1);
    // Saving on goes on from this copy, without a conflict.
    let next = f.save_after(&c.mine, draft("three")).await.unwrap();
    assert_eq!(next.note, None);
    assert_eq!(next.draft_id, c.mine.draft_id);
}

#[tokio::test]
async fn use_the_other_copy_moves_mine_to_trash_and_keeps_theirs() {
    let f = setup().await;
    let c = f.conflict().await;
    let chosen = f
        .choose(&c, c.other, crate::DraftKeep::Other)
        .await
        .unwrap();
    assert_eq!(chosen.outcome, crate::ChoiceOutcome::Done);
    assert_eq!(chosen.kept, Some(c.other));
    assert_eq!(chosen.trashed[0].message, c.mine.message_id);
    assert_eq!(chosen.trashed.len(), 2);
    assert_eq!(f.imap.uids(DRAFTS), vec![c.other_uid]);
    let trash = f.messages("Trash");
    assert_eq!(trash.len(), 2);
    // This composer's text is in Trash, not lost.
    assert!(trash
        .iter()
        .any(|m| String::from_utf8_lossy(&m.raw).contains("two")));
    assert_eq!(f.expunges(), Vec::<String>::new());
    // The other copy opens, and saving on from it is no conflict (it has no
    // row here: another device wrote it). Its old copy goes to Trash.
    let opened = f.engine.open_draft(c.other).await.unwrap();
    assert_eq!(opened.draft_id.as_deref(), Some(c.first.draft_id.as_str()));
    let next = f
        .save(
            Some(&c.first.draft_id),
            Draft {
                saved_copy: Some(c.other),
                ..draft("changed there, and here")
            },
        )
        .await
        .unwrap();
    assert_eq!(next.note, None, "{next:?}");
    assert_eq!(next.draft_id, c.first.draft_id);
    assert_eq!(f.messages(DRAFTS).len(), 1);
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn undo_moves_a_trashed_copy_back_to_drafts() {
    let f = setup().await;
    let c = f.conflict().await;
    let chosen = f.choose(&c, c.other, crate::DraftKeep::Mine).await.unwrap();
    let trash = chosen.trash_folder.unwrap();
    let back: Vec<MessageId> = chosen.trashed.iter().filter_map(|t| t.in_trash).collect();
    let report = f
        .engine
        .move_messages(
            crate::model::ActionSelection {
                folder: trash,
                messages: back,
                conversations: Vec::new(),
            },
            crate::model::MoveTarget::Folder(chosen.drafts_folder),
        )
        .await
        .unwrap();
    assert!(report
        .results
        .iter()
        .all(|r| r.outcome == crate::model::ActionOutcome::Done));
    assert_eq!(f.messages(DRAFTS).len(), 3, "all three copies are back");
    assert!(f.messages("Trash").is_empty());
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn a_copy_changed_again_while_choosing_is_refused_and_named() {
    let f = setup().await;
    let c = f.conflict().await;
    // The other device saved once more (not yet read here).
    f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <other-device-2@example.org>\r\nX-WeMailIt-Draft-Id: {}\r\n\
             X-WeMailIt-Draft-Rev: 3\r\nSubject: Plans\r\n\r\nchanged there again\r\n",
            c.first.draft_id
        )
        .as_bytes(),
    );
    let before = f.imap.uids(DRAFTS);
    for keep in [crate::DraftKeep::Mine, crate::DraftKeep::Other] {
        let chosen = f.choose(&c, c.other, keep).await.unwrap();
        assert_eq!(chosen.outcome, crate::ChoiceOutcome::ChangedAgain);
        assert_eq!(chosen.trashed.len(), 0, "{:?}", chosen.trashed);
        let newest = chosen.other_copy.expect("the newest copy is named");
        assert_eq!(
            f.engine.message(newest).await.unwrap().message_id_header,
            Some("other-device-2@example.org".to_owned())
        );
    }
    assert_eq!(f.imap.uids(DRAFTS), before, "nothing was moved");
    assert!(f.messages("Trash").is_empty());
    assert!(!f.commands().iter().any(|c| c.starts_with("UID MOVE")));
}

#[tokio::test]
async fn a_copy_gone_or_replaced_while_choosing_is_refused() {
    let f = setup().await;
    let c = f.conflict().await;
    // The other copy was removed on the other device.
    f.imap.expunge(DRAFTS, c.other_uid);
    let chosen = f.choose(&c, c.other, crate::DraftKeep::Mine).await.unwrap();
    assert_eq!(chosen.outcome, crate::ChoiceOutcome::ChangedAgain);
    assert!(f.messages("Trash").is_empty());
    // This composer's copy was saved over in another tab (a newer copy of
    // its draft): refused too.
    let f = setup().await;
    let c = f.conflict().await;
    f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <other-tab@example.org>\r\nX-WeMailIt-Draft-Id: {}\r\n\
             X-WeMailIt-Draft-Rev: 2\r\nSubject: Plans\r\n\r\nanother tab\r\n",
            c.mine.draft_id
        )
        .as_bytes(),
    );
    let chosen = f
        .choose(&c, c.other, crate::DraftKeep::Other)
        .await
        .unwrap();
    assert_eq!(chosen.outcome, crate::ChoiceOutcome::ChangedAgain);
    assert!(f.messages("Trash").is_empty());
    assert_eq!(f.messages(DRAFTS).len(), 4);
    assert!(!f.commands().iter().any(|c| c.starts_with("UID MOVE")));
}

#[tokio::test]
async fn a_choice_must_name_this_drafts_copy() {
    let f = setup().await;
    let c = f.conflict().await;
    let wrong = f
        .engine
        .choose_draft_copy(crate::DraftChoice {
            mine: c.mine.message_id,
            draft_id: c.first.draft_id.clone(),
            other: c.other,
            keep: crate::DraftKeep::Mine,
        })
        .await
        .unwrap_err();
    assert!(matches!(wrong, Error::NotFound { .. }), "{wrong:?}");
    let same = f
        .choose(&c, c.mine.message_id, crate::DraftKeep::Mine)
        .await
        .unwrap_err();
    assert!(matches!(same, Error::InvalidAction { .. }), "{same:?}");
    // An other copy that is not (or no longer) in this Drafts folder: no
    // choice to make, nothing moved.
    let gone = f
        .choose(&c, MessageId(999_999), crate::DraftKeep::Mine)
        .await
        .unwrap();
    assert_eq!(gone.outcome, crate::ChoiceOutcome::ChangedAgain);
    assert_eq!(gone.other_copy, None);
    assert_eq!(f.messages(DRAFTS).len(), 3);
}

#[tokio::test]
async fn without_move_a_choice_copies_and_expunges_only_those_uids() {
    let f = setup_with(FakeConfig {
        move_ext: false,
        ..FakeConfig::default()
    })
    .await;
    let c = f.conflict().await;
    let chosen = f.choose(&c, c.other, crate::DraftKeep::Mine).await.unwrap();
    assert_eq!(chosen.outcome, crate::ChoiceOutcome::Done);
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert_eq!(f.messages("Trash").len(), 2);
    let expunges = f.expunges();
    assert_eq!(expunges.len(), 1, "{expunges:?}");
    assert!(expunges[0].starts_with("UID EXPUNGE"));
    assert!(expunges[0].contains(&c.other_uid.to_string()));
    assert!(expunges[0].contains(&c.older_uid.to_string()));
    assert!(f.commands().iter().any(|c| c.starts_with("UID COPY")));
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn without_move_or_uidplus_a_choice_is_refused_and_both_stay() {
    let f = setup_with(FakeConfig {
        move_ext: false,
        uidplus: false,
        ..FakeConfig::default()
    })
    .await;
    let c = f.conflict().await;
    let err = f
        .choose(&c, c.other, crate::DraftKeep::Mine)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert_eq!(f.messages(DRAFTS).len(), 3);
    assert!(f.messages("Trash").is_empty());
    assert_eq!(f.expunges(), Vec::<String>::new());
}

/// A WeMailIt draft written on another device (no record of it here) saves
/// on from its copy without a conflict: its old copy goes to Trash.
#[tokio::test]
async fn a_draft_from_another_device_saves_on_without_a_conflict() {
    let f = setup().await;
    let id = "0123456789abcdef0123456789abcdef";
    let theirs = f.imap.add_raw(
        DRAFTS,
        format!(
            "Message-ID: <device@example.org>\r\nX-WeMailIt-Draft-Id: {id}\r\n\
             X-WeMailIt-Draft-Rev: 4\r\nTo: bob@example.org\r\nSubject: Plans\r\n\r\nthere\r\n"
        )
        .as_bytes(),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let entry = f.drafts_rows().await[0].clone();
    let saved = f
        .save(
            Some(id),
            Draft {
                saved_copy: Some(entry.message),
                ..draft("there, and here")
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.note, None, "{saved:?}");
    assert_eq!(saved.draft_id, id);
    assert_eq!(saved.old_copy, OldCopy::MovedToTrash);
    assert!(!f.imap.uids(DRAFTS).contains(&theirs));
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert_eq!(f.messages("Trash").len(), 1);
    assert_eq!(f.expunges(), Vec::<String>::new());
}

// ---------------------------------------------------- round two: Save To Sent

impl Fixture {
    /// Sends a saved draft while Sent cannot take its copy: the draft is
    /// kept here ("Sent · Kept Here") with the message as it was sent.
    async fn sent_but_kept(&self) -> DraftSaved {
        let saved = self.save(None, draft("ready")).await.unwrap();
        self.imap.with(|s| s.fail_append = true);
        let outcome = self
            .engine
            .send_message(
                self.account.id,
                Draft {
                    saved_copy: Some(saved.message_id),
                    saved_draft_id: Some(saved.draft_id.clone()),
                    ..draft("ready")
                },
                None,
            )
            .await
            .unwrap();
        let (_, removal) = outcome.sent_copy.into_parts();
        assert_eq!(removal.unwrap().outcome().await, DraftRemoval::KeptHere);
        saved
    }

    fn sent_appends(&self) -> usize {
        self.commands()
            .iter()
            .filter(|c| *c == "APPEND Sent")
            .count()
    }

    async fn save_to_sent(&self, copy: MessageId, key: &str) -> crate::Result<crate::SavedToSent> {
        self.engine
            .save_draft_to_sent(copy, crate::IdempotencyKey::new(key).unwrap())
            .await
    }
}

#[tokio::test]
async fn save_to_sent_puts_the_sent_message_in_sent_then_removes_the_draft() {
    let f = setup().await;
    let saved = f.sent_but_kept().await;
    let rows = f.drafts_rows().await;
    assert!(rows[0].sent_copy_missing, "Save To Sent is offered");
    f.imap.with(|s| s.fail_append = false);
    let appends = f.sent_appends();
    let done = f.save_to_sent(saved.message_id, "sts-1").await.unwrap();
    assert!(!done.already_saved);
    assert!(!done.replayed);
    assert_eq!(done.draft, DraftRemoval::Removed);
    assert_eq!(done.sent_folder, f.folder(FolderRole::Sent).await);
    assert!(done.sent_message.is_some());
    assert_eq!(f.sent_appends(), appends + 1);
    let sent = f.messages("Sent");
    assert_eq!(sent.len(), 1);
    assert!(sent[0].flags.iter().any(|f| f == "\\Seen"));
    // Exactly the message that was sent: no draft headers.
    assert_eq!(header(&sent[0].raw, "X-WeMailIt-Draft-Id").len(), 0);
    assert_eq!(
        header(&sent[0].raw, "Message-ID"),
        header(&f.smtp.messages()[0].data, "Message-ID")
    );
    assert!(f.messages(DRAFTS).is_empty());
    let commands = f.commands();
    let append = commands.iter().rposition(|c| *c == "APPEND Sent").unwrap();
    let expunge = commands
        .iter()
        .rposition(|c| c.starts_with("UID EXPUNGE"))
        .expect("the draft is removed by its UID");
    assert!(append < expunge, "the copy in Sent is saved first");
    f.assert_no_plain_expunge();
    // Nothing waits any more.
    let again = f.save_to_sent(saved.message_id, "sts-2").await.unwrap_err();
    assert!(
        matches!(again, Error::NotFound { .. } | Error::Refused(_)),
        "{again:?}"
    );
}

/// Save To Sent put the message in Sent, but the draft could not be removed
/// (`not_removed`): it is listed as in Sent, never as kept here waiting for
/// Save To Sent, and a sync does not change that.
#[tokio::test]
async fn a_draft_left_after_save_to_sent_is_listed_as_in_sent() {
    let f = setup_with(FakeConfig {
        uidplus: false,
        move_ext: false,
        ..FakeConfig::default()
    })
    .await;
    let saved = f.sent_but_kept().await;
    f.imap.with(|s| s.fail_append = false);
    let done = f.save_to_sent(saved.message_id, "sts-1").await.unwrap();
    assert_eq!(done.draft, DraftRemoval::NotRemoved);
    assert_eq!(f.messages("Sent").len(), 1);
    assert_eq!(f.messages(DRAFTS).len(), 1, "the draft stays");
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sent, Some(DraftSentState::InSent));
    assert!(!rows[0].sent_copy_missing, "Save To Sent is not offered");
    f.engine.sync_account(f.account.id).await.unwrap();
    let rows = f.drafts_rows().await;
    assert_eq!(rows[0].sent, Some(DraftSentState::InSent));
    assert!(!rows[0].sent_copy_missing);
    assert_eq!(f.expunges(), Vec::<String>::new());
}

#[tokio::test]
async fn a_failed_save_to_sent_keeps_the_draft_and_can_be_retried() {
    let f = setup().await;
    let saved = f.sent_but_kept().await;
    // Sent still cannot take it.
    let err = f.save_to_sent(saved.message_id, "sts-1").await.unwrap_err();
    assert!(!matches!(err, Error::Busy(_)), "{err:?}");
    assert!(f.messages("Sent").is_empty());
    assert_eq!(f.messages(DRAFTS).len(), 1, "the draft stays");
    assert_eq!(f.expunges(), Vec::<String>::new());
    assert!(f.drafts_rows().await[0].sent_copy_missing, "still offered");
    // The same key tries again (nothing was done the first time).
    f.imap.with(|s| s.fail_append = false);
    let done = f.save_to_sent(saved.message_id, "sts-1").await.unwrap();
    assert!(!done.replayed);
    assert_eq!(done.draft, DraftRemoval::Removed);
    assert_eq!(f.messages("Sent").len(), 1);
    // A repeat answers the first outcome and appends nothing.
    let appends = f.sent_appends();
    let repeat = f.save_to_sent(saved.message_id, "sts-1").await.unwrap();
    assert!(repeat.replayed);
    assert_eq!(repeat.draft, DraftRemoval::Removed);
    assert_eq!(repeat.sent_folder, done.sent_folder);
    assert_eq!(f.sent_appends(), appends);
    assert_eq!(f.messages("Sent").len(), 1, "never two copies");
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn save_to_sent_does_not_append_what_sent_already_holds() {
    let f = setup().await;
    let saved = f.sent_but_kept().await;
    f.imap.with(|s| s.fail_append = false);
    // An earlier try got there, but its answer was lost.
    let submitted = f.smtp.messages()[0].data.clone();
    f.imap.add_raw("Sent", &submitted);
    let appends = f.sent_appends();
    let done = f.save_to_sent(saved.message_id, "sts-1").await.unwrap();
    assert!(done.already_saved);
    assert_eq!(done.draft, DraftRemoval::Removed);
    assert_eq!(f.sent_appends(), appends, "nothing was appended");
    assert_eq!(f.messages("Sent").len(), 1);
    assert!(f.messages(DRAFTS).is_empty());
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn save_to_sent_is_refused_for_a_draft_with_nothing_waiting() {
    let f = setup().await;
    let saved = f.save(None, draft("not sent")).await.unwrap();
    let err = f.save_to_sent(saved.message_id, "sts-1").await.unwrap_err();
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert_eq!(f.messages(DRAFTS).len(), 1);
    assert!(f.messages("Sent").is_empty());
    assert!(!f.drafts_rows().await[0].sent_copy_missing);
}

#[tokio::test]
async fn a_sent_message_marked_deleted_in_sent_does_not_count_as_saved() {
    let f = setup().await;
    let saved = f.sent_but_kept().await;
    f.imap.with(|s| s.fail_append = false);
    // Another client deleted the copy in Sent and has not expunged it yet.
    let submitted = f.smtp.messages()[0].data.clone();
    let uid = f.imap.add_raw("Sent", &submitted);
    f.imap.with(|s| {
        let sent = s.mailboxes.iter_mut().find(|m| m.name == "Sent").unwrap();
        let m = sent.messages.iter_mut().find(|m| m.uid == uid).unwrap();
        m.flags.push("\\Deleted".into());
    });
    let appends = f.sent_appends();
    let done = f.save_to_sent(saved.message_id, "sts-1").await.unwrap();
    assert!(
        !done.already_saved,
        "a \\Deleted match is not the copy in Sent"
    );
    assert_eq!(f.sent_appends(), appends + 1, "appended again");
    assert_eq!(f.messages("Sent").len(), 2);
    assert_eq!(done.draft, DraftRemoval::Removed);
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn a_kept_sent_message_goes_when_its_draft_moves_to_trash() {
    let f = setup().await;
    let saved = f.sent_but_kept().await;
    assert_eq!(f.engine.sent_messages_kept_for_tests(f.account.id).await, 1);
    let drafts = f.folder(FolderRole::Drafts).await;
    let report = f
        .engine
        .move_messages(
            crate::model::ActionSelection {
                folder: drafts,
                messages: vec![saved.message_id],
                conversations: Vec::new(),
            },
            crate::model::MoveTarget::Trash,
        )
        .await
        .unwrap();
    assert_eq!(report.results[0].outcome, crate::model::ActionOutcome::Done);
    assert_eq!(f.engine.sent_messages_kept_for_tests(f.account.id).await, 0);
    // Moved back, it is the person's copy, without Save To Sent.
    let in_trash = report.results[0].moved_to.unwrap();
    f.engine
        .move_messages(
            crate::model::ActionSelection {
                folder: f.folder(FolderRole::Trash).await,
                messages: vec![in_trash],
                conversations: Vec::new(),
            },
            crate::model::MoveTarget::Folder(drafts),
        )
        .await
        .unwrap();
    let rows = f.drafts_rows().await;
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].sent_copy_missing);
    assert!(f.messages("Sent").is_empty());
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn a_kept_sent_message_goes_when_its_draft_is_removed_elsewhere() {
    let f = setup().await;
    let saved = f.sent_but_kept().await;
    let uid = f.messages(DRAFTS)[0].uid;
    assert_eq!(f.engine.sent_messages_kept_for_tests(f.account.id).await, 1);
    // Another client removed the draft; the next sync sees it gone.
    f.imap.expunge(DRAFTS, uid);
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.engine.sent_messages_kept_for_tests(f.account.id).await, 0);
    let err = f.save_to_sent(saved.message_id, "sts-1").await.unwrap_err();
    assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
    assert!(f.messages("Sent").is_empty());
}

#[tokio::test]
async fn a_draft_sent_twice_without_a_sent_copy_saves_both_to_sent() {
    let f = setup().await;
    let saved = f.sent_but_kept().await;
    // Sent again from the same kept draft, and again without a Sent copy:
    // the first message is not lost, both wait.
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                ..draft("ready")
            },
            None,
        )
        .await
        .unwrap();
    let (_, removal) = outcome.sent_copy.into_parts();
    assert_eq!(removal.unwrap().outcome().await, DraftRemoval::KeptHere);
    assert_eq!(f.engine.sent_messages_kept_for_tests(f.account.id).await, 2);
    f.imap.with(|s| s.fail_append = false);
    let done = f.save_to_sent(saved.message_id, "sts-1").await.unwrap();
    assert_eq!(done.draft, DraftRemoval::Removed);
    let mut in_sent: Vec<Vec<String>> = f
        .messages("Sent")
        .iter()
        .map(|m| header(&m.raw, "Message-ID"))
        .collect();
    let mut submitted: Vec<Vec<String>> = f
        .smtp
        .messages()
        .iter()
        .map(|m| header(&m.data, "Message-ID"))
        .collect();
    in_sent.sort();
    submitted.sort();
    assert_eq!(in_sent, submitted, "each sent message is in Sent once");
    assert_eq!(f.engine.sent_messages_kept_for_tests(f.account.id).await, 0);
    assert!(f.messages(DRAFTS).is_empty());
    f.assert_no_plain_expunge();
}

#[tokio::test]
async fn a_choice_without_a_trash_folder_is_refused_and_both_stay() {
    let f = setup().await;
    let c = f.conflict().await;
    f.imap.with(|s| s.mailboxes.retain(|m| m.name != "Trash"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let err = f
        .choose(&c, c.other, crate::DraftKeep::Mine)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert_eq!(f.messages(DRAFTS).len(), 3);
    assert!(!f.commands().iter().any(|c| c.starts_with("UID MOVE")));
    assert_eq!(f.expunges(), Vec::<String>::new());
}

#[test]
fn only_an_exact_single_draft_header_counts() {
    let id = "0123456789abcdef0123456789abcdef";
    let m = DraftMarks::parse(
        format!(
            "X-WeMailIt-Draft-Id: {id}\r\nX-WeMailIt-Draft-Rev: 4\r\nMessage-ID: <a@b>\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(m.draft_id.as_deref(), Some(id));
    assert_eq!(m.revision, Some(4));
    assert_eq!(m.message_id.as_deref(), Some("a@b"));
    for bad in [
        format!("X-WeMailIt-Draft-Id: {id}\r\nX-WeMailIt-Draft-Id: {id}\r\n"),
        format!("X-WeMailIt-Draft-Id: {}\r\n", id.to_ascii_uppercase()),
        format!("X-WeMailIt-Draft-Id: {id}x\r\n"),
        format!("X-WeMailIt-Draft-Id: <{id}>\r\n"),
        "X-WeMailIt-Draft-Id:\r\n".to_owned(),
    ] {
        let m = DraftMarks::parse(bad.as_bytes());
        assert_eq!(m.draft_id, None, "{bad:?}");
        assert!(m.any_id);
    }
    let m = DraftMarks::parse(b"Message-ID: <a@b>\r\nMessage-ID: <c@d>\r\n\r\n");
    assert_eq!(m.message_id, None, "two Message-IDs: none");
    let m = DraftMarks::parse(b"X-WeMailIt-Draft-Rev: 99999999999\r\n\r\n");
    assert_eq!(m.revision, None);
}

#[test]
fn a_draft_reads_back_and_a_sealed_one_is_read_only() {
    let raw = b"From: Ada <ada@example.org>\r\nTo: bob@example.org, Carol <carol@example.org>\r\n\
        Cc: dan@example.org\r\nBcc: eve@example.org\r\nSubject: Plans\r\n\
        In-Reply-To: <parent@example.org>\r\n\
        X-WeMailIt-Draft-Id: 0123456789abcdef0123456789abcdef\r\nX-WeMailIt-Draft-Rev: 3\r\n\
        Message-ID: <copy@example.org>\r\n\r\nHello\r\n";
    let d = crate::mime::parse_draft(raw).unwrap();
    assert_eq!(d.from.unwrap().address, "ada@example.org");
    assert_eq!(d.to.len(), 2);
    assert_eq!(d.cc, vec![addr("dan@example.org")]);
    assert_eq!(d.bcc, vec![addr("eve@example.org")]);
    assert_eq!(d.in_reply_to.as_deref(), Some("parent@example.org"));
    assert_eq!(d.marks.revision, Some(3));
    assert!(!d.sealed);
    let sealed = crate::mime::parse_draft(
        b"Subject: x\r\nContent-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; \
          boundary=b\r\n\r\n--b\r\n\r\nx\r\n--b--\r\n",
    )
    .unwrap();
    assert!(sealed.sealed);
}
