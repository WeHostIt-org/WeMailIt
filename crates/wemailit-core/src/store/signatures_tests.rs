//! Signatures and templates on both back ends: the limits, names ignoring
//! case, the defaults, Recently Removed for 30 days and then the rows
//! deleted with their pictures and files, kept per owner.

use crate::config::AccountConfig;
use crate::model::AccountId;
use crate::owner::OwnerId;
use crate::signatures::{
    CheckedSignature, CheckedTemplate, Cleaned, ItemRefusal, SignatureFormat, StoredPicture,
    TemplateFileData, MAX_SIGNATURES, MAX_TEMPLATE_STORAGE_BYTES, RECENTLY_REMOVED_SECONDS,
};
use crate::store::test_support::{on_postgres, test_store};
use crate::store::Store;

on_postgres!(
    a_signature_is_created_saved_removed_and_restored,
    names_are_unique_ignoring_case_and_the_list_holds_fifty,
    defaults_follow_the_signatures_and_the_accounts,
    removed_items_are_deleted_after_thirty_days_with_their_pictures,
    another_owners_items_are_never_seen_or_changed,
    a_template_keeps_its_files_in_order_and_within_the_storage,
    the_dash_line_is_on_until_turned_off,
);

const DAY: i64 = 86_400;
const NOW: i64 = 1_800_000_000;

fn alice() -> OwnerId {
    OwnerId::new("alice").unwrap()
}

fn bob() -> OwnerId {
    OwnerId::new("bob").unwrap()
}

fn account(store: &mut Store, owner: &OwnerId, email: &str) -> AccountId {
    store
        .insert_account(
            owner,
            &AccountConfig::mailcow("Ada", email, "mail.example.org"),
            u32::MAX,
        )
        .unwrap()
        .unwrap()
}

fn sig(name: &str) -> CheckedSignature {
    CheckedSignature {
        name: name.into(),
        format: SignatureFormat::Rich,
        body: "<p>Dana</p>".into(),
        pictures: Vec::new(),
        cleaned: Cleaned::default(),
    }
}

fn picture() -> StoredPicture {
    StoredPicture {
        content_id: "0123456789abcdef0123456789abcdef@wemailit".into(),
        content_type: "image/png".into(),
        filename: "logo.png".into(),
        data: vec![1, 2, 3],
    }
}

fn template(name: &str, files: Vec<TemplateFileData>) -> CheckedTemplate {
    CheckedTemplate {
        name: name.into(),
        account: None,
        subject: String::new(),
        html: "<p>Hi [First Name]</p>".into(),
        kept_files: Vec::new(),
        files,
        cleaned: Cleaned::default(),
    }
}

fn file(name: &str, size: usize) -> TemplateFileData {
    TemplateFileData {
        filename: name.into(),
        content_type: "application/pdf".into(),
        content_id: None,
        data: vec![7; size],
    }
}

fn names(store: &Store, owner: &OwnerId, now: i64) -> Vec<(String, bool)> {
    store
        .signature_list(owner, &[], now)
        .unwrap()
        .signatures
        .into_iter()
        .map(|s| (s.name, s.removed_at.is_some()))
        .collect()
}

#[test]
fn a_signature_is_created_saved_removed_and_restored() {
    let mut store = test_store();
    let me = alice();
    let mut with_picture = sig("Work Full");
    with_picture.pictures.push(picture());
    let s = store
        .create_signature(&me, &with_picture, NOW)
        .unwrap()
        .unwrap();
    assert_eq!(s.pictures, vec![picture()]);
    let list = store.signature_list(&me, &[], NOW).unwrap();
    assert_eq!(list.signatures[0].picture_count, 1);
    assert_eq!(list.signatures[0].picture_bytes, 3);

    let saved = store
        .save_signature(&me, s.id, &sig("Work Short"), NOW + 1)
        .unwrap()
        .unwrap();
    assert_eq!(saved.name, "Work Short");
    assert!(saved.pictures.is_empty());
    assert_eq!(saved.updated_at, NOW + 1);

    let removed = store.remove_signature(&me, s.id, NOW + 2).unwrap().unwrap();
    assert_eq!(removed.removed_at, Some(NOW + 2));
    // Removed: no longer saved or removed again.
    assert_eq!(
        store.save_signature(&me, s.id, &sig("X"), NOW + 3).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        store.remove_signature(&me, s.id, NOW + 3).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        names(&store, &me, NOW + 3),
        [("Work Short".to_owned(), true)]
    );
    let back = store
        .restore_signature(&me, s.id, NOW + 4)
        .unwrap()
        .unwrap();
    assert_eq!(back.removed_at, None);
}

#[test]
fn names_are_unique_ignoring_case_and_the_list_holds_fifty() {
    let mut store = test_store();
    let me = alice();
    let first = store
        .create_signature(&me, &sig("Work"), NOW)
        .unwrap()
        .unwrap();
    assert_eq!(
        store.create_signature(&me, &sig("WORK"), NOW).unwrap(),
        Err(ItemRefusal::NameTaken("Work".into()))
    );
    // A removed one frees its name; restoring it then is refused.
    store.remove_signature(&me, first.id, NOW).unwrap().unwrap();
    store
        .create_signature(&me, &sig("work"), NOW)
        .unwrap()
        .unwrap();
    assert_eq!(
        store.restore_signature(&me, first.id, NOW).unwrap(),
        Err(ItemRefusal::NameTaken("work".into()))
    );
    for i in 1..MAX_SIGNATURES {
        store
            .create_signature(&me, &sig(&format!("S{i}")), NOW)
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        store.create_signature(&me, &sig("One More"), NOW).unwrap(),
        Err(ItemRefusal::Full)
    );
}

#[test]
fn defaults_follow_the_signatures_and_the_accounts() {
    let mut store = test_store();
    let me = alice();
    let work = account(&mut store, &me, "dana@work.example");
    let home = account(&mut store, &me, "dana@home.example");
    let full = store
        .create_signature(&me, &sig("Full"), NOW)
        .unwrap()
        .unwrap();
    let short = store
        .create_signature(&me, &sig("Short"), NOW)
        .unwrap()
        .unwrap();
    store
        .set_signature_defaults(&me, work, Some(full.id), Some(short.id))
        .unwrap()
        .unwrap();
    let list = store.signature_list(&me, &[work, home], NOW).unwrap();
    assert_eq!(list.defaults[0].new_messages, Some(full.id));
    assert_eq!(list.defaults[0].replies, Some(short.id));
    assert_eq!(list.defaults[1].new_messages, None);

    // A removed signature reads as No Signature, and comes back with Restore.
    store.remove_signature(&me, short.id, NOW).unwrap().unwrap();
    let list = store.signature_list(&me, &[work], NOW).unwrap();
    assert_eq!(list.defaults[0].replies, None);
    store
        .restore_signature(&me, short.id, NOW)
        .unwrap()
        .unwrap();
    let list = store.signature_list(&me, &[work], NOW).unwrap();
    assert_eq!(list.defaults[0].replies, Some(short.id));

    // Only listed signatures of the owner, only the owner's accounts.
    store.remove_signature(&me, short.id, NOW).unwrap().unwrap();
    assert_eq!(
        store
            .set_signature_defaults(&me, work, Some(short.id), None)
            .unwrap(),
        Err(ItemRefusal::NotFound)
    );
    let theirs = account(&mut store, &bob(), "bob@example.org");
    assert_eq!(
        store
            .set_signature_defaults(&me, theirs, None, None)
            .unwrap(),
        Err(ItemRefusal::AccountNotFound)
    );
    let bobs = store
        .create_signature(&bob(), &sig("Bob"), NOW)
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .set_signature_defaults(&me, work, Some(bobs.id), None)
            .unwrap(),
        Err(ItemRefusal::NotFound)
    );
}

#[test]
fn removed_items_are_deleted_after_thirty_days_with_their_pictures() {
    let mut store = test_store();
    let me = alice();
    let work = account(&mut store, &me, "dana@work.example");
    let mut with_picture = sig("Old");
    with_picture.pictures.push(picture());
    let old = store
        .create_signature(&me, &with_picture, NOW)
        .unwrap()
        .unwrap();
    store
        .set_signature_defaults(&me, work, Some(old.id), None)
        .unwrap()
        .unwrap();
    store.remove_signature(&me, old.id, NOW).unwrap().unwrap();
    let t = store
        .create_template(&me, &template("Old", vec![file("a.pdf", 10)]), NOW)
        .unwrap()
        .unwrap();
    store.remove_template(&me, t.id, NOW).unwrap().unwrap();

    // A second before 30 days: still listed.
    let at = NOW + RECENTLY_REMOVED_SECONDS;
    assert_eq!(names(&store, &me, at - 1).len(), 1);
    // A day later: hidden from reads, never restored.
    let later = at + DAY;
    assert!(names(&store, &me, later).is_empty());
    assert!(store.signature(&me, old.id, later).unwrap().is_none());
    assert_eq!(
        store.restore_signature(&me, old.id, later).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert!(store
        .template_list(&me, later)
        .unwrap()
        .templates
        .is_empty());
    // The next write deletes the rows, the pictures and files with them.
    store
        .create_signature(&me, &sig("New"), later)
        .unwrap()
        .unwrap();
    let left: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM signature_pictures", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    let files: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM template_files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(files, 0);
    assert_eq!(store.template_list(&me, later).unwrap().file_bytes, 0);
    let list = store.signature_list(&me, &[work], later).unwrap();
    assert_eq!(list.defaults[0].new_messages, None);
}

#[test]
fn another_owners_items_are_never_seen_or_changed() {
    let mut store = test_store();
    let me = alice();
    let s = store
        .create_signature(&me, &sig("Mine"), NOW)
        .unwrap()
        .unwrap();
    let t = store
        .create_template(&me, &template("Mine", vec![file("a.pdf", 3)]), NOW)
        .unwrap()
        .unwrap();
    let other = bob();
    assert!(store
        .signature_list(&other, &[], NOW)
        .unwrap()
        .signatures
        .is_empty());
    assert!(store.signature(&other, s.id, NOW).unwrap().is_none());
    assert_eq!(
        store.save_signature(&other, s.id, &sig("X"), NOW).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        store.remove_signature(&other, s.id, NOW).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        store.restore_signature(&other, s.id, NOW).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert!(store
        .template_list(&other, NOW)
        .unwrap()
        .templates
        .is_empty());
    assert!(store.template(&other, t.id, NOW).unwrap().is_none());
    let file_id = t.files[0].id;
    assert!(store
        .template_file(&other, t.id, file_id, NOW)
        .unwrap()
        .is_none());
    assert_eq!(
        store.template_kept(&other, t.id, &[file_id]).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        store
            .save_template(&other, t.id, &template("X", Vec::new()), NOW)
            .unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        store.remove_template(&other, t.id, NOW).unwrap(),
        Err(ItemRefusal::NotFound)
    );
    // Untouched.
    assert_eq!(
        store.signature(&me, s.id, NOW).unwrap().unwrap().name,
        "Mine"
    );
    assert_eq!(
        store
            .template_file(&me, t.id, file_id, NOW)
            .unwrap()
            .unwrap()
            .data,
        vec![7; 3]
    );
}

#[test]
fn a_template_keeps_its_files_in_order_and_within_the_storage() {
    let mut store = test_store();
    let me = alice();
    let t = store
        .create_template(
            &me,
            &template("Invoice", vec![file("a.pdf", 10), file("b.pdf", 20)]),
            NOW,
        )
        .unwrap()
        .unwrap();
    let (a, b) = (t.files[0].id, t.files[1].id);
    assert_eq!(store.template_list(&me, NOW).unwrap().file_bytes, 30);
    // Keep b, then a, add c; nothing else.
    let kept = store.template_kept(&me, t.id, &[b, a]).unwrap().unwrap();
    assert_eq!(kept.files, vec![(b, None, 20), (a, None, 10)]);
    let mut next = template("Invoice", vec![file("c.pdf", 5)]);
    next.kept_files = vec![b];
    let saved = store
        .save_template(&me, t.id, &next, NOW + 1)
        .unwrap()
        .unwrap();
    let order: Vec<&str> = saved.files.iter().map(|f| f.filename.as_str()).collect();
    assert_eq!(order, ["b.pdf", "c.pdf"]);
    assert_eq!(store.template_list(&me, NOW).unwrap().file_bytes, 25);
    // A file that is not this template's is refused by its place.
    assert_eq!(
        store.template_kept(&me, t.id, &[b, a]).unwrap(),
        Err(ItemRefusal::FileNotFound(1))
    );

    // 100 MB per person, removed templates included (the stored size is
    // what counts; a small file stands in for a large one).
    let big = store
        .create_template(&me, &template("Big", vec![file("big.bin", 1)]), NOW)
        .unwrap()
        .unwrap();
    store.remove_template(&me, big.id, NOW).unwrap().unwrap();
    store
        .conn
        .execute(
            "UPDATE template_files SET size = ?1 WHERE id = ?2",
            wemailit_sql::params![
                i64::try_from(MAX_TEMPLATE_STORAGE_BYTES).unwrap() - 25,
                big.files[0].id
            ],
        )
        .unwrap();
    assert_eq!(
        store
            .create_template(&me, &template("More", vec![file("x.bin", 1)]), NOW)
            .unwrap(),
        Err(ItemRefusal::StorageFull(MAX_TEMPLATE_STORAGE_BYTES))
    );
    // Without files it still fits.
    store
        .create_template(&me, &template("Words", Vec::new()), NOW)
        .unwrap()
        .unwrap();
}

#[test]
fn the_dash_line_is_on_until_turned_off() {
    let mut store = test_store();
    let me = alice();
    assert!(store.signature_list(&me, &[], NOW).unwrap().dash_line);
    store.set_signature_dash_line(&me, false).unwrap();
    assert!(!store.signature_list(&me, &[], NOW).unwrap().dash_line);
    assert!(store.signature_list(&bob(), &[], NOW).unwrap().dash_line);
    store.set_signature_dash_line(&me, true).unwrap();
    assert!(store.signature_list(&me, &[], NOW).unwrap().dash_line);
}
