//! Tags on mail (design/mockups/tags.html): keywords put on and taken off
//! with `UID STORE`, the earlier state for Undo (D15), folders that keep no
//! new keywords (D8), a tag's own list and counts (D9).

use super::*;
use crate::tags::{Keyword, KeywordChange};

fn tag(keyword: &str, add: bool) -> KeywordChange {
    KeywordChange {
        keyword: Keyword::new(keyword).unwrap(),
        add,
    }
}

fn has(flags: &[String], keyword: &str) -> bool {
    flags.iter().any(|f| f.eq_ignore_ascii_case(keyword))
}

#[tokio::test]
async fn a_tag_goes_on_and_off_with_the_earlier_state_for_undo() {
    for (name, config) in configs() {
        let f = setup(config).await;
        let inbox = f.folder("INBOX").await;
        let plan = f.message("INBOX", "Plan").await;
        let conversation = f.conversation_of("INBOX", "Plan").await;
        f.clear_commands();

        let report = f
            .engine
            .set_keyword(
                conversations(inbox.id, &[conversation]),
                tag("finance", true),
            )
            .await
            .unwrap();
        // "Plan" and "Re: Plan" are in the Inbox; the reply in Sent is not
        // touched (D9).
        assert_eq!(
            outcomes(&report),
            [ActionOutcome::Done, ActionOutcome::Done],
            "{name}"
        );
        for r in &report.results {
            assert_eq!(r.before.and_then(|b| b.keyword), Some(false), "{name}");
        }
        assert!(
            has(&f.server.flags("INBOX", plan.uid).unwrap(), "finance"),
            "{name}"
        );
        let stores: Vec<String> = changing(&f.commands());
        assert_eq!(stores.len(), 1, "{name}: {stores:?}");
        assert!(
            stores[0].ends_with("+FLAGS (finance)"),
            "{name}: {stores:?}"
        );
        // Stored as confirmed, shown in the listing of the folder.
        assert!(has(
            &f.message("INBOX", "Plan").await.flags.keywords,
            "finance"
        ));
        let page = f
            .engine
            .list_conversations(inbox.id, Paging::first(10))
            .await
            .unwrap();
        let row = page.items.iter().find(|c| c.id == conversation).unwrap();
        assert_eq!(row.keywords, ["finance"], "{name}");
        let sent = f.folder("Sent").await;
        let page = f
            .engine
            .list_conversations(sent.id, Paging::first(10))
            .await
            .unwrap();
        assert!(page.items.iter().all(|c| c.keywords.is_empty()), "{name}");

        // Counted once per conversation, twice per message.
        let counts = f.engine.keyword_counts().await.unwrap();
        assert_eq!(counts.len(), 1, "{name}");
        assert_eq!(
            (counts[0].conversations, counts[0].messages),
            (1, 2),
            "{name}"
        );

        // Off again: the earlier state says it was on.
        let report = f
            .engine
            .set_keyword(messages(inbox.id, &[plan.id]), tag("FINANCE", false))
            .await
            .unwrap();
        assert_eq!(outcomes(&report), [ActionOutcome::Done], "{name}");
        assert_eq!(report.results[0].before.and_then(|b| b.keyword), Some(true));
        assert!(!has(&f.server.flags("INBOX", plan.uid).unwrap(), "finance"));
        f.assert_no_drift().await;
    }
}

#[tokio::test]
async fn undo_keeps_a_message_that_already_had_the_tag() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let lunch = f.message("INBOX", "Lunch").await;
    // Tagged in another program; WeMailIt has not synced since.
    f.server.set_flags("INBOX", plan.uid, &["Finance"]);
    let report = f
        .engine
        .set_keyword(
            messages(inbox.id, &[plan.id, lunch.id]),
            tag("finance", true),
        )
        .await
        .unwrap();
    let before: Vec<Option<bool>> = report
        .results
        .iter()
        .map(|r| r.before.and_then(|b| b.keyword))
        .collect();
    assert_eq!(before, [Some(true), Some(false)]);
}

#[tokio::test]
async fn a_folder_that_keeps_no_new_keywords_is_refused_before_anything_is_sent() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let lunch = f.message("INBOX", "Lunch").await;
    f.server.set_flags("INBOX", plan.uid, &["finance"]);
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.engine.keyword_rules(inbox.id).await.unwrap(), None);
    f.server
        .with(|s| s.permanent_flags = PermanentFlags::KeywordsListed);
    f.clear_commands();

    let err = f
        .engine
        .set_keyword(messages(inbox.id, &[lunch.id]), tag("legal", true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Refused);
    assert!(client(&err).message.contains("does not accept new tags"));
    assert_eq!(changing(&f.commands()), Vec::<String>::new());
    let rules = f.engine.keyword_rules(inbox.id).await.unwrap().unwrap();
    assert!(!rules.any_new);
    assert!(rules.accepts("finance") && !rules.accepts("legal"));

    // A keyword the folder already keeps still works, and taking one off is
    // always tried.
    let report = f
        .engine
        .set_keyword(messages(inbox.id, &[lunch.id]), tag("finance", true))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    let report = f
        .engine
        .set_keyword(messages(inbox.id, &[lunch.id]), tag("legal", false))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
}

#[tokio::test]
async fn a_read_only_folder_and_a_refusal_change_nothing() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    f.server.with(|s| {
        s.fail
            .push(("UID STORE".into(), "NO [NOPERM] Denied".into()));
    });
    let err = f
        .engine
        .set_keyword(messages(inbox.id, &[plan.id]), tag("finance", true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Refused);
    assert_eq!(
        f.message("INBOX", "Plan").await.flags.keywords,
        Vec::<String>::new()
    );
    assert!(f
        .server
        .flags("INBOX", plan.uid)
        .unwrap()
        .iter()
        .all(|k| k != "finance"));
}

#[tokio::test]
async fn a_folder_opened_read_only_is_refused_before_anything_is_sent() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    f.server.with(|s| s.read_only.push("INBOX".into()));
    f.clear_commands();
    let err = f
        .engine
        .set_keyword(messages(inbox.id, &[plan.id]), tag("finance", true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Refused);
    assert_eq!(changing(&f.commands()), Vec::<String>::new());
    assert_eq!(
        f.message("INBOX", "Plan").await.flags.keywords,
        Vec::<String>::new()
    );
}

/// The Read-Only Folder state: a folder the server opens read-only is
/// remembered as such after a refused change (a tag or any other) and after a
/// sync, so the tag menu can show it before the click; a sync that finds the
/// folder writable again forgets it.
#[tokio::test]
async fn a_read_only_folder_is_remembered_after_a_refused_change_and_a_sync() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    assert_eq!(f.engine.keyword_rules(inbox.id).await.unwrap(), None);

    // A refused tag change: nothing sent, and the folder known read-only.
    f.server.with(|s| s.read_only.push("INBOX".into()));
    f.clear_commands();
    let err = f
        .engine
        .set_keyword(messages(inbox.id, &[plan.id]), tag("finance", false))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Refused);
    assert_eq!(changing(&f.commands()), Vec::<String>::new());
    let rules = f.engine.keyword_rules(inbox.id).await.unwrap().unwrap();
    assert!(rules.read_only && rules.limits_tags());

    // Writable again: the next sync forgets it (it allows every tag).
    f.server.with(|s| s.read_only.clear());
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.engine.keyword_rules(inbox.id).await.unwrap(), None);

    // A sync alone finds it read-only, before any change is tried.
    f.server.with(|s| s.read_only.push("INBOX".into()));
    f.clear_commands();
    f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(changing(&f.commands()), Vec::<String>::new());
    let rules = f.engine.keyword_rules(inbox.id).await.unwrap().unwrap();
    assert!(rules.read_only);

    // Any refused change notes it too (here: Flag).
    f.server.with(|s| s.read_only.clear());
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.engine.keyword_rules(inbox.id).await.unwrap(), None);
    f.server.with(|s| s.read_only.push("INBOX".into()));
    let err = f
        .engine
        .set_flags(
            messages(inbox.id, &[plan.id]),
            FlagChange {
                seen: None,
                flagged: Some(true),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Refused);
    assert!(
        f.engine
            .keyword_rules(inbox.id)
            .await
            .unwrap()
            .unwrap()
            .read_only
    );
    f.assert_no_drift().await;
}

/// D8 known from a sync: a folder that keeps no new keywords is remembered
/// after a sync, writable but limited; one without a limit is not.
#[tokio::test]
async fn a_sync_remembers_a_folder_that_keeps_no_new_keywords() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    f.server.set_flags("INBOX", plan.uid, &["finance"]);
    f.server
        .with(|s| s.permanent_flags = PermanentFlags::KeywordsListed);
    f.engine.sync_account(f.account.id).await.unwrap();
    let rules = f.engine.keyword_rules(inbox.id).await.unwrap().unwrap();
    assert!(!rules.read_only && !rules.any_new);
    assert!(rules.accepts("finance") && !rules.accepts("legal"));
    let sent = f.folder("Sent").await;
    let sent_rules = f.engine.keyword_rules(sent.id).await.unwrap().unwrap();
    assert!(!sent_rules.read_only);
}

/// Security review L3: a `STORE` answered without the new flags is judged
/// from the flags read again, never recorded as done on trust.
#[tokio::test]
async fn a_store_answered_without_flags_is_checked_again() {
    // The server kept it: done, and stored as the server has it.
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    f.server.with(|s| s.silent_store = true);
    let report = f
        .engine
        .set_keyword(messages(inbox.id, &[plan.id]), tag("finance", true))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    assert!(has(
        &f.message("INBOX", "Plan").await.flags.keywords,
        "finance"
    ));

    // The server said OK but did not keep it: failed, nothing stored.
    let lunch = f.message("INBOX", "Lunch").await;
    f.server.with(|s| s.ignore_new_keywords = true);
    let report = f
        .engine
        .set_keyword(messages(inbox.id, &[lunch.id]), tag("legal", true))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Failed]);
    assert!(!has(
        &f.message("INBOX", "Lunch").await.flags.keywords,
        "legal"
    ));
    f.assert_no_drift().await;
}

/// Security review L4: only keywords that could be tags are remembered from
/// a server's `PERMANENTFLAGS`.
#[tokio::test]
async fn a_hostile_permanent_flags_list_keeps_only_real_keywords() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let lunch = f.message("INBOX", "Lunch").await;
    let long = "k".repeat(60);
    f.server
        .set_flags("INBOX", plan.uid, &["finance", &long, "$Forwarded"]);
    f.server
        .with(|s| s.permanent_flags = PermanentFlags::KeywordsListed);
    let report = f
        .engine
        .set_keyword(messages(inbox.id, &[lunch.id]), tag("finance", true))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    let rules = f.engine.keyword_rules(inbox.id).await.unwrap().unwrap();
    assert!(!rules.any_new);
    assert_eq!(rules.keywords, ["finance"]);
    assert!(rules.accepts("finance"));
    assert!(!rules.accepts(&long));
    assert!(!rules.accepts("$Forwarded"));
}

#[tokio::test]
async fn listed_tags_are_counted_by_name() {
    let f = setup(FakeConfig::default()).await;
    let plan = f.message("INBOX", "Plan").await;
    f.server.set_flags("INBOX", plan.uid, &["Finance", "other"]);
    f.engine.sync_account(f.account.id).await.unwrap();
    let counts = f
        .engine
        .keyword_counts_of(vec![
            Keyword::new("finance").unwrap(),
            Keyword::new("nowhere").unwrap(),
        ])
        .await
        .unwrap();
    assert_eq!(counts.len(), 1);
    assert_eq!(counts[0].keyword, "Finance");
    assert_eq!((counts[0].conversations, counts[0].messages), (1, 1));
}

#[tokio::test]
async fn a_tags_own_list_leaves_out_junk_and_trash() {
    let f = setup(FakeConfig::default()).await;
    let plan = f.message("INBOX", "Plan").await;
    let lunch = f.message("INBOX", "Lunch").await;
    f.server.set_flags("INBOX", plan.uid, &["finance"]);
    f.server.set_flags("INBOX", lunch.uid, &["$Junk", "\\Seen"]);
    f.server.add(
        "Spam",
        &Spec::new("x@example.org", "Win").date("Tue, 04 Jun 2024 09:00:00 +0000"),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let win = f.message("Spam", "Win").await;
    f.server.set_flags("Spam", win.uid, &["finance"]);
    f.engine.sync_account(f.account.id).await.unwrap();

    let page = f
        .engine
        .keyword_conversations(Keyword::new("Finance").unwrap(), Paging::first(10))
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].folder_id, f.folder("INBOX").await.id);
    assert_eq!(page.items[0].conversation.keywords, ["finance"]);

    // Taking it off everywhere covers Junk too (not Trash).
    let places = f
        .engine
        .keyword_places(Keyword::new("finance").unwrap())
        .await
        .unwrap();
    assert_eq!(places.messages, 2);
    assert_eq!(places.folders.len(), 2);

    // Counts leave out Junk, and marks such as $Junk are never listed.
    let counts = f.engine.keyword_counts().await.unwrap();
    let names: Vec<&str> = counts.iter().map(|c| c.keyword.as_str()).collect();
    assert_eq!(names, ["finance"]);
    assert_eq!(counts[0].messages, 1);
}
