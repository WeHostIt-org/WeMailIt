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
    let money = store.tag_entry(&me, finance.id).unwrap().unwrap();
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
        .tag_entry(&me, work)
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

    // The list leaves out and deletes the entry removed 31 days ago.
    let list = store.tag_list(&me, NOW).unwrap();
    assert_eq!(names(&list), [("Kept", false), ("Recent", true)]);
    assert_eq!(store.tag_entry(&me, finance.id).unwrap(), None);
    assert_eq!(
        store.restore_tag(&me, finance.id, NOW).unwrap(),
        Err(TagRefusal::NotFound)
    );
    assert!(store.tag_entry(&bob(), his.id).unwrap().is_some());
    // Its keyword is free again for a new Finance.
    let again = create(&mut store, &me, "Finance", NOW);
    assert_eq!(again.keyword, "finance");
    assert_ne!(again.id, finance.id);
    // A listed tag is never deleted however old; the 29-day one restores.
    assert!(store.tag_entry(&me, kept.id).unwrap().is_some());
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
    assert_eq!(store.tag_entry(&other, hers.id).unwrap(), None);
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
    let still = store.tag_entry(&alice(), hers.id).unwrap().unwrap();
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
