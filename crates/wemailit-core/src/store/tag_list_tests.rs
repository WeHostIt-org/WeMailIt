//! The desktop app's tag list (`tag_list`) on both back ends: the same rules
//! as the server's own list (limits, names ignoring case, fixed keywords,
//! Recently Removed for 30 days and then only the list entry deleted), kept
//! per owner.

use super::test_support::{on_postgres, test_store};
use super::*;
use crate::tags::{
    Keyword, TagColor, TagEntry, TagRefusal, MAX_TAGS, MAX_TAG_ROWS, RECENTLY_REMOVED_SECONDS,
};

on_postgres!(
    a_tag_is_created_renamed_recoloured_removed_and_restored,
    names_are_unique_ignoring_case_in_any_language,
    the_list_holds_twenty_and_the_five_common_tags_are_offered,
    removed_tags_leave_the_list_after_thirty_days,
    adopting_a_found_keyword_and_bringing_a_removed_one_back,
    another_owners_tags_are_never_seen_or_changed,
    an_owner_keeps_at_most_two_hundred_rows,
    a_tag_restored_on_day_29_is_still_listed_on_day_40,
    at_exactly_thirty_days_an_entry_is_hidden_but_kept,
    adopting_a_removed_tag_whose_name_is_now_taken_is_refused,
    the_table_refuses_duplicate_keywords_names_and_bad_values,
);

const DAY: i64 = 86_400;
const NOW: i64 = 1_800_000_000;

fn alice() -> OwnerId {
    OwnerId::new("alice").unwrap()
}

fn bob() -> OwnerId {
    OwnerId::new("bob").unwrap()
}

fn create(store: &mut Store, owner: &OwnerId, name: &str, now: i64) -> TagEntry {
    store
        .create_tag(owner, name, None, now)
        .unwrap()
        .unwrap_or_else(|r| panic!("{name}: {r:?}"))
}

fn names(list: &[TagEntry]) -> Vec<(&str, bool)> {
    list.iter()
        .map(|t| (t.name.as_str(), t.removed_at.is_some()))
        .collect()
}

#[test]
fn a_tag_is_created_renamed_recoloured_removed_and_restored() {
    let mut store = test_store();
    let me = alice();
    let finance = create(&mut store, &me, "Finance", NOW);
    assert_eq!(finance.keyword, "finance");
    assert_eq!(finance.color, TagColor::Cyan);
    let harbor = create(&mut store, &me, "Project Harbor", NOW);
    assert_eq!(harbor.keyword, "project_harbor");
    // The next colour in turn.
    assert_eq!(harbor.color, TagColor::Green);
    // By name.
    let list = store.tag_list(&me, NOW).unwrap();
    assert_eq!(
        names(&list),
        [("Finance", false), ("Project Harbor", false)]
    );

    // A rename keeps the keyword (D17); name and colour change together.
    let renamed = store
        .change_tag(
            &me,
            finance.id,
            Some("Money"),
            Some(TagColor::Amber),
            NOW + 1,
        )
        .unwrap()
        .unwrap();
    assert_eq!(renamed.name, "Money");
    assert_eq!(renamed.color, TagColor::Amber);
    assert_eq!(renamed.keyword, "finance");
    // A rename to a taken name changes neither.
    assert_eq!(
        store
            .change_tag(
                &me,
                finance.id,
                Some("project harbor"),
                Some(TagColor::Pink),
                NOW
            )
            .unwrap(),
        Err(TagRefusal::NameTaken("Project Harbor".into()))
    );
    let money = store.tag_entry(&me, finance.id, NOW).unwrap().unwrap();
    assert_eq!(
        (money.name.as_str(), money.color),
        ("Money", TagColor::Amber)
    );

    // Removed: marked, kept under Recently Removed, not changeable.
    let removed = store
        .remove_tag(&me, finance.id, NOW + 10)
        .unwrap()
        .unwrap();
    assert_eq!(removed.removed_at, Some(NOW + 10));
    assert_eq!(
        store.remove_tag(&me, finance.id, NOW + 11).unwrap(),
        Err(TagRefusal::NotFound)
    );
    assert_eq!(
        store
            .change_tag(&me, finance.id, Some("Again"), None, NOW)
            .unwrap(),
        Err(TagRefusal::NotFound)
    );
    let list = store.tag_list(&me, NOW + 20).unwrap();
    assert_eq!(names(&list), [("Project Harbor", false), ("Money", true)]);

    // Restored with its colour; restoring a listed tag answers it as it is.
    let back = store
        .restore_tag(&me, finance.id, NOW + 30)
        .unwrap()
        .unwrap();
    assert_eq!(back.removed_at, None);
    assert_eq!(back.color, TagColor::Amber);
    assert_eq!(
        store.restore_tag(&me, finance.id, NOW + 31).unwrap(),
        Ok(back)
    );
    assert_eq!(
        store.restore_tag(&me, 9_999, NOW).unwrap(),
        Err(TagRefusal::NotFound)
    );
}

#[test]
fn names_are_unique_ignoring_case_in_any_language() {
    let mut store = test_store();
    let me = alice();
    create(&mut store, &me, "Ärger", NOW);
    // SQLite's lower() knows only English letters; the list compares in Rust.
    assert_eq!(
        store.create_tag(&me, "ärger", None, NOW).unwrap(),
        Err(TagRefusal::NameTaken("Ärger".into()))
    );
    create(&mut store, &me, "Finance", NOW);
    assert_eq!(
        store.create_tag(&me, " FINANCE", None, NOW).unwrap(),
        Err(TagRefusal::NameTaken("Finance".into()))
    );
    // A keyword kept by a renamed, removed tag is not given out again.
    let old = create(&mut store, &me, "Legal", NOW);
    store
        .change_tag(&me, old.id, Some("Law"), None, NOW)
        .unwrap()
        .unwrap();
    store.remove_tag(&me, old.id, NOW).unwrap().unwrap();
    let legal_two = create(&mut store, &me, "Legal", NOW);
    assert_ne!(legal_two.id, old.id);
    assert_eq!(legal_two.keyword, "legal_2");
    let entw = create(&mut store, &me, "Entwürfe", NOW);
    assert_eq!(entw.keyword, "entw&APw-rfe");
}

#[test]
fn the_list_holds_twenty_and_the_five_common_tags_are_offered() {
    let mut store = test_store();
    let me = alice();
    assert_eq!(store.add_common_tags(&me, NOW).unwrap(), 5);
    let list = store.tag_list(&me, NOW).unwrap();
    let common: Vec<(&str, &str, TagColor)> = list
        .iter()
        .map(|t| (t.name.as_str(), t.keyword.as_str(), t.color))
        .collect();
    assert_eq!(
        common,
        [
            ("Important", "$label1", TagColor::Pink),
            ("Later", "$label5", TagColor::Grey),
            ("Personal", "$label3", TagColor::Green),
            ("To Do", "$label4", TagColor::Blue),
            ("Work", "$label2", TagColor::Amber),
        ]
    );
    // Again: nothing new.
    assert_eq!(store.add_common_tags(&me, NOW).unwrap(), 0);
    // A removed one comes back.
    let work = list.iter().find(|t| t.name == "Work").unwrap().id;
    store.remove_tag(&me, work, NOW).unwrap().unwrap();
    assert_eq!(store.add_common_tags(&me, NOW + 1).unwrap(), 1);
    assert!(store
        .tag_entry(&me, work, NOW + 1)
        .unwrap()
        .unwrap()
        .removed_at
        .is_none());

    for n in 5..MAX_TAGS {
        create(&mut store, &me, &format!("Tag {n}"), NOW);
    }
    assert_eq!(
        store.create_tag(&me, "One Too Many", None, NOW).unwrap(),
        Err(TagRefusal::Full)
    );
    // Full: adopt and restore are refused too.
    let finance = Keyword::new("finance").unwrap();
    assert_eq!(
        store
            .adopt_tag(&me, &finance, "finance", None, NOW)
            .unwrap(),
        Err(TagRefusal::Full)
    );
    let one = store
        .tag_list(&me, NOW)
        .unwrap()
        .into_iter()
        .find(|t| t.name == "Tag 5")
        .unwrap();
    store.remove_tag(&me, one.id, NOW).unwrap().unwrap();
    create(&mut store, &me, "Instead", NOW);
    assert_eq!(
        store.restore_tag(&me, one.id, NOW).unwrap(),
        Err(TagRefusal::Full)
    );
}

#[test]
fn removed_tags_leave_the_list_after_thirty_days() {
    let mut store = test_store();
    let me = alice();
    let finance = create(&mut store, &me, "Finance", NOW);
    let recent = create(&mut store, &me, "Recent", NOW);
    let kept = create(&mut store, &me, "Kept", NOW - 400 * DAY);
    store
        .remove_tag(&me, finance.id, NOW - 31 * DAY)
        .unwrap()
        .unwrap();
    store
        .remove_tag(&me, recent.id, NOW - 29 * DAY)
        .unwrap()
        .unwrap();
    // Bob's old removed tag is his own: Alice's list never touches it.
    let his = create(&mut store, &bob(), "Finance", NOW);
    store
        .remove_tag(&bob(), his.id, NOW - 40 * DAY)
        .unwrap()
        .unwrap();

    // The list (a read) leaves out the entry removed 31 days ago; it is
    // hidden everywhere, but still there until the next create.
    let list = store.tag_list(&me, NOW).unwrap();
    assert_eq!(names(&list), [("Kept", false), ("Recent", true)]);
    assert_eq!(store.tag_entry(&me, finance.id, NOW).unwrap(), None);
    assert!(store
        .tag_entry(&me, finance.id, NOW - 31 * DAY)
        .unwrap()
        .is_some());
    assert_eq!(
        store.restore_tag(&me, finance.id, NOW).unwrap(),
        Err(TagRefusal::NotFound)
    );
    // The create deletes it, so its keyword is free again for a new Finance.
    let again = create(&mut store, &me, "Finance", NOW);
    assert_eq!(again.keyword, "finance");
    assert_ne!(again.id, finance.id);
    assert_eq!(
        store.tag_entry(&me, finance.id, NOW - 31 * DAY).unwrap(),
        None
    );
    // Bob's old removed tag is his own: Alice's create never deleted it.
    assert!(store
        .tag_entry(&bob(), his.id, NOW - 40 * DAY)
        .unwrap()
        .is_some());
    // A listed tag is never deleted however old; the 29-day one restores.
    assert!(store.tag_entry(&me, kept.id, NOW).unwrap().is_some());
    store.restore_tag(&me, recent.id, NOW).unwrap().unwrap();
    // Exactly 30 days after removal it can no longer be restored.
    store.remove_tag(&me, recent.id, NOW).unwrap().unwrap();
    assert_eq!(
        store
            .restore_tag(&me, recent.id, NOW + RECENTLY_REMOVED_SECONDS)
            .unwrap(),
        Err(TagRefusal::NotFound)
    );
}

#[test]
fn adopting_a_found_keyword_and_bringing_a_removed_one_back() {
    let mut store = test_store();
    let me = alice();
    let label = Keyword::new("$Label4").unwrap();
    let todo = store
        .adopt_tag(&me, &label, "To Do", None, NOW)
        .unwrap()
        .unwrap();
    assert_eq!(todo.keyword, "$Label4");
    assert_eq!(
        store
            .adopt_tag(&me, &Keyword::new("$label4").unwrap(), "To Do", None, NOW)
            .unwrap(),
        Err(TagRefusal::AlreadyListed)
    );
    // The common tags skip it (same keyword).
    assert_eq!(store.add_common_tags(&me, NOW).unwrap(), 4);
    // Removed, then adopted again: the same row comes back.
    store.remove_tag(&me, todo.id, NOW).unwrap().unwrap();
    let back = store
        .adopt_tag(&me, &label, "to do", Some(TagColor::Pink), NOW + 5)
        .unwrap()
        .unwrap();
    assert_eq!(back.id, todo.id);
    assert_eq!(back.color, TagColor::Pink);
    // A found keyword whose name is taken.
    let project = Keyword::new("work").unwrap();
    assert_eq!(
        store.adopt_tag(&me, &project, "Work", None, NOW).unwrap(),
        Err(TagRefusal::NameTaken("Work".into()))
    );
    // Creating a removed tag's name brings that row back, keyword and all.
    let work = store
        .tag_list(&me, NOW)
        .unwrap()
        .into_iter()
        .find(|t| t.name == "Work")
        .unwrap();
    store.remove_tag(&me, work.id, NOW).unwrap().unwrap();
    let again = create(&mut store, &me, "WORK", NOW + 1);
    assert_eq!(again.id, work.id);
    assert_eq!(again.keyword, "$label2");
    assert_eq!(again.name, "Work");
}

#[test]
fn another_owners_tags_are_never_seen_or_changed() {
    let mut store = test_store();
    let hers = create(&mut store, &alice(), "Secret", NOW);
    let other = bob();
    assert_eq!(store.tag_list(&other, NOW).unwrap(), Vec::new());
    assert_eq!(store.tag_entry(&other, hers.id, NOW).unwrap(), None);
    assert_eq!(
        store
            .change_tag(&other, hers.id, Some("Mine"), Some(TagColor::Pink), NOW)
            .unwrap(),
        Err(TagRefusal::NotFound)
    );
    assert_eq!(
        store.remove_tag(&other, hers.id, NOW).unwrap(),
        Err(TagRefusal::NotFound)
    );
    assert_eq!(
        store.restore_tag(&other, hers.id, NOW).unwrap(),
        Err(TagRefusal::NotFound)
    );
    // Bob's own tag of the same name and keyword is his own row.
    let his = create(&mut store, &other, "Secret", NOW);
    assert_eq!(his.keyword, "secret");
    assert_ne!(his.id, hers.id);
    let still = store.tag_entry(&alice(), hers.id, NOW).unwrap().unwrap();
    assert_eq!(still, hers);
}

#[test]
fn an_owner_keeps_at_most_two_hundred_rows() {
    let mut store = test_store();
    let me = alice();
    for n in 0..MAX_TAG_ROWS {
        let t = create(&mut store, &me, &format!("Old {n}"), NOW);
        store.remove_tag(&me, t.id, NOW).unwrap().unwrap();
    }
    assert_eq!(
        store.create_tag(&me, "New", None, NOW).unwrap(),
        Err(TagRefusal::TooManyRows)
    );
    assert_eq!(
        store
            .adopt_tag(&me, &Keyword::new("found").unwrap(), "found", None, NOW)
            .unwrap(),
        Err(TagRefusal::TooManyRows)
    );
    // Bringing a removed one back adds no row.
    let back = create(&mut store, &me, "Old 5", NOW);
    assert!(back.removed_at.is_none());
    // Once the removed ones are past their 30 days, there is room again.
    let later = NOW + RECENTLY_REMOVED_SECONDS + 1;
    create(&mut store, &me, "New", later);
}

#[test]
fn a_tag_restored_on_day_29_is_still_listed_on_day_40() {
    let mut store = test_store();
    let me = alice();
    let t = create(&mut store, &me, "Travel", NOW);
    store.remove_tag(&me, t.id, NOW).unwrap().unwrap();
    store
        .restore_tag(&me, t.id, NOW + 29 * DAY)
        .unwrap()
        .unwrap();
    // A create at day 40 runs the 30-day delete: the restored tag stays.
    create(&mut store, &me, "Other", NOW + 40 * DAY);
    let list = store.tag_list(&me, NOW + 40 * DAY).unwrap();
    assert_eq!(names(&list), [("Other", false), ("Travel", false)]);
    assert_eq!(
        store.tag_entry(&me, t.id, NOW + 40 * DAY).unwrap(),
        Some(TagEntry {
            removed_at: None,
            ..t
        })
    );
}

#[test]
fn at_exactly_thirty_days_an_entry_is_hidden_but_kept() {
    let mut store = test_store();
    let me = alice();
    let t = create(&mut store, &me, "Travel", NOW);
    store.remove_tag(&me, t.id, NOW).unwrap().unwrap();
    let edge = NOW + RECENTLY_REMOVED_SECONDS;
    // One second before: still under Recently Removed, and restorable.
    let before = store.tag_list(&me, edge - 1).unwrap();
    assert_eq!(names(&before), [("Travel", true)]);
    // At exactly 30 days: hidden and no longer restorable…
    assert_eq!(store.tag_list(&me, edge).unwrap(), Vec::new());
    assert_eq!(store.tag_entry(&me, t.id, edge).unwrap(), None);
    assert_eq!(
        store.restore_tag(&me, t.id, edge).unwrap(),
        Err(TagRefusal::NotFound)
    );
    // …but not deleted (only "more than 30 days" is): a create of the same
    // name brings that row back, keyword and all.
    let back = create(&mut store, &me, "travel", edge);
    assert_eq!(back.id, t.id);
    assert_eq!(back.keyword, "travel");
    assert_eq!(back.removed_at, None);
}

#[test]
fn adopting_a_removed_tag_whose_name_is_now_taken_is_refused() {
    let mut store = test_store();
    let me = alice();
    let finance = create(&mut store, &me, "Finance", NOW);
    store.remove_tag(&me, finance.id, NOW).unwrap().unwrap();
    // Another tag now carries the name.
    let money = create(&mut store, &me, "Money", NOW);
    store
        .change_tag(&me, money.id, Some("Finance"), None, NOW)
        .unwrap()
        .unwrap();
    let keyword = Keyword::new("finance").unwrap();
    assert_eq!(
        store
            .adopt_tag(&me, &keyword, "finance", None, NOW + 1)
            .unwrap(),
        Err(TagRefusal::NameTaken("Finance".into()))
    );
    // Nothing changed: the removed one is still removed.
    let list = store.tag_list(&me, NOW + 1).unwrap();
    assert_eq!(names(&list), [("Finance", false), ("Finance", true)]);
}

#[test]
fn the_table_refuses_duplicate_keywords_names_and_bad_values() {
    let mut store = test_store();
    let me = alice();
    let t = create(&mut store, &me, "Finance", NOW);
    store.remove_tag(&me, t.id, NOW).unwrap().unwrap();
    let insert = |store: &Store, owner: &str, name: &str, color: &str, keyword: &str, removed| {
        store.conn.execute(
            "INSERT INTO tag_list (owner, name, color, keyword, created_at, updated_at, \
                 removed_at) VALUES (?1, ?2, ?3, ?4, 0, 0, ?5)",
            params![owner, name, color, keyword, removed],
        )
    };
    // The keyword once per owner ignoring case, removed rows too.
    assert!(insert(&store, "alice", "Other", "blue", "FINANCE", None::<i64>).is_err());
    // The name once among the listed tags (ASCII case).
    insert(&store, "alice", "Money", "blue", "money", None::<i64>).unwrap();
    assert!(insert(&store, "alice", "MONEY", "blue", "money_2", None::<i64>).is_err());
    // A removed row may share a listed name.
    insert(&store, "alice", "Money", "blue", "money_3", Some(NOW)).unwrap();
    // Another owner's rows are their own.
    insert(&store, "bob", "Money", "blue", "money", None::<i64>).unwrap();
    // Values the store never writes.
    assert!(insert(&store, "alice", "X", "red", "x", None::<i64>).is_err());
    assert!(insert(&store, "alice", "", "blue", "y", None::<i64>).is_err());
    assert!(insert(&store, "alice", &"n".repeat(41), "blue", "z", None::<i64>).is_err());
    assert!(insert(
        &store,
        "alice",
        "Long",
        "blue",
        &"k".repeat(51),
        None::<i64>
    )
    .is_err());
    assert!(insert(&store, "alice", "Empty", "blue", "", None::<i64>).is_err());
    // A name of 40 letters outside English fits (characters, not bytes).
    insert(
        &store,
        "alice",
        &"ä".repeat(40),
        "blue",
        "umlauts",
        None::<i64>,
    )
    .unwrap();
}

/// A store file from before the tag list (version 30) that holds mail data
/// opens, gains the empty table, keeps its rows, and takes tags.
#[test]
fn a_version_30_file_with_data_gains_the_tag_list() {
    let dir = std::env::temp_dir().join(format!("wemailit-taglist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v30.sqlite3");
    let _ = std::fs::remove_file(&path);
    {
        let conn = Conn::open_sqlite(&path).unwrap();
        super::migrations::migrate_to(&conn, 30).unwrap();
        let config = serde_json::to_string(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
        conn.batch(&format!(
            "INSERT INTO accounts (id, owner, config_json, created_at) \
               VALUES (1, 'local', '{config}', 0);
             INSERT INTO folders (id, account_id, path, name, role, selectable) \
               VALUES (5, 1, 'INBOX', 'INBOX', 'inbox', 1);"
        ))
        .unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 30);
    }
    let mut store = Store::open(&path).unwrap();
    let me = OwnerId::local();
    assert_eq!(store.accounts(&me).unwrap().len(), 1);
    assert!(store.folder(&me, FolderId(5)).unwrap().is_some());
    assert_eq!(store.tag_list(&me, NOW).unwrap(), Vec::new());
    let t = create(&mut store, &me, "Finance", NOW);
    assert_eq!(store.tag_list(&me, NOW).unwrap(), vec![t]);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
