//! Contacts round two against the DAV fake: new, changed, deleted, copied
//! and restored contacts, Recently Deleted and export.

use super::*;
use crate::contacts::edit::{ContactFields, FieldEntry};
use crate::contacts::vcard::{Label, LabelKind};
use crate::contacts::{
    ContactQuery, ContactWrite, DeleteOutcome, ExportTarget, RestoreOutcome, MAX_DELETE,
};
use crate::model::DavItemId;

/// Nothing under Recently Deleted (shown in full when there is something).
const NO_COPIES: Vec<crate::contacts::DeletedContact> = Vec::new();

/// A card written by another program, with fields WeMailIt does not show.
const RICH: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Other//EN\r\nUID:rich-1\r\nFN:Mira Okafor\r\nN:Okafor;Mira;;;\r\nitem1.EMAIL;type=INTERNET;type=pref:mira@okafor.example\r\nitem1.X-ABLabel:Studio\r\nTEL;TYPE=CELL:+1 555 0100\r\nX-SOCIALPROFILE;type=twitter:x-apple:mira\r\nPHOTO;ENCODING=b;TYPE=PNG:iVBORw0KGgo=\r\nNOTE:Line one\\nline two\r\nEND:VCARD\r\n";

const OLD: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:2.1\r\nFN:Old Card\r\nEMAIL:old@example.org\r\nEND:VCARD\r\n";

fn label(kind: LabelKind) -> Label {
    Label { kind, custom: None }
}

/// A new contact: Ada Lovelace with one address and one number.
fn ada() -> ContactFields {
    ContactFields {
        given: "Ada".into(),
        family: "Lovelace".into(),
        emails: vec![FieldEntry {
            label: label(LabelKind::Work),
            value: "ada@example.org".into(),
        }],
        phones: vec![FieldEntry {
            label: label(LabelKind::Mobile),
            value: "+44 20 7946 0000".into(),
        }],
        ..ContactFields::default()
    }
}

/// The two books (Personal, writable; Team, read-only) after a sync, with
/// `personal` holding `cards`.
struct Books {
    personal_path: String,
    team_path: String,
    personal: DavCollectionId,
    team: DavCollectionId,
}

async fn books(env: &Env, cards: &[(&str, &[u8])]) -> Books {
    let personal_path = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let team_path = env.dav.add_collection(DavKind::Contacts, "team", "Team");
    env.dav.with(|s| {
        s.collections
            .iter_mut()
            .find(|c| c.path == team_path)
            .unwrap()
            .read_only = true;
    });
    env.dav.put_item(&team_path, "jonas.vcf", JONAS_CARD);
    for (name, card) in cards {
        env.dav.put_item(&personal_path, name, card);
    }
    sync_contacts_now(env).await;
    let listed = env.handle.address_books().await.unwrap();
    let id = |name: &str| listed[0].books.iter().find(|b| b.name == name).unwrap().id;
    Books {
        personal: id("Personal"),
        team: id("Team"),
        personal_path,
        team_path,
    }
}

/// The id of the contact whose name contains `text`.
async fn find(env: &Env, text: &str) -> DavItemId {
    let page = env
        .handle
        .contacts(ContactQuery {
            text: text.into(),
            limit: 10,
            ..ContactQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1, "{text}: {page:?}");
    page.items[0].id
}

/// The body of item `name` of the collection at `path` on the server.
fn on_server(env: &Env, path: &str, name: &str) -> Option<Vec<u8>> {
    env.dav.with(|s| {
        s.collections
            .iter()
            .find(|c| c.path == path)
            .unwrap()
            .items
            .get(name)
            .map(|(_, body)| body.clone())
    })
}

/// The requests that change something on the server.
fn writes(env: &Env) -> Vec<crate::dav::fake::Logged> {
    env.dav
        .log()
        .into_iter()
        .filter(|l| matches!(l.method.as_str(), "PUT" | "DELETE"))
        .collect()
}

fn saved(write: ContactWrite) -> crate::contacts::ContactCard {
    match write {
        ContactWrite::Saved {
            contact,
            kept: true,
            ..
        } => contact,
        other => panic!("not saved: {other:?}"),
    }
}

/// The fields of stored contact `id` with its revision.
async fn read(env: &Env, id: DavItemId) -> (ContactFields, String) {
    let contact = env.handle.contact(id).await.unwrap();
    assert_eq!(contact.editable, Ok(()));
    (contact.fields.unwrap().fields, contact.revision.unwrap())
}

#[tokio::test]
async fn a_new_contact_is_a_vcard_3_written_only_where_nothing_is() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[]).await;
    env.dav.clear_log();

    let contact = saved(env.handle.create_contact(b.personal, ada()).await.unwrap());
    assert_eq!(contact.summary.name, "Ada Lovelace");
    assert_eq!(contact.summary.book, b.personal);
    assert!(contact.revision.is_some());

    let puts = writes(&env);
    assert_eq!(puts.len(), 1, "{puts:?}");
    assert_eq!(puts[0].method, "PUT");
    assert_eq!(puts[0].if_none_match.as_deref(), Some("*"));
    assert_eq!(puts[0].if_match, None);
    let name = puts[0]
        .path
        .strip_prefix(&b.personal_path)
        .unwrap()
        .to_owned();
    assert_eq!(
        name.get(name.len().saturating_sub(4)..),
        Some(".vcf"),
        "{name}"
    );
    let body = String::from_utf8(on_server(&env, &b.personal_path, &name).unwrap()).unwrap();
    for line in [
        "BEGIN:VCARD\r\n",
        "VERSION:3.0\r\n",
        "FN:Ada Lovelace\r\n",
        "N:Lovelace;Ada;;;\r\n",
        "PRODID:",
        "REV:",
        "UID:",
        "ada@example.org\r\n",
        "END:VCARD\r\n",
    ] {
        assert!(body.contains(line), "{line:?} missing: {body}");
    }
    // The UID is the file name.
    let uid = name.trim_end_matches(".vcf");
    assert!(body.contains(&format!("UID:{uid}\r\n")), "{body}");
    // It is listed and found by completion at once.
    assert_eq!(find(&env, "lovelace").await, contact.summary.id);
}

#[tokio::test]
async fn an_edit_changes_only_the_edited_lines() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let (base, revision) = read(&env, id).await;
    let mut fields = base.clone();
    fields.title = "Architect".into();
    fields.phones[0].value = "+1 555 0199".into();
    env.dav.clear_log();

    let contact = saved(
        env.handle
            .update_contact(id, revision.clone(), base, fields)
            .await
            .unwrap(),
    );
    let puts = writes(&env);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].if_match.as_deref(), Some(revision.as_str()));
    assert_ne!(contact.revision.as_deref(), Some(revision.as_str()));

    let after = String::from_utf8(on_server(&env, &b.personal_path, "mira.vcf").unwrap()).unwrap();
    let before = String::from_utf8(RICH.to_vec()).unwrap();
    // Everything not edited is there byte for byte.
    for line in before.split_inclusive("\r\n") {
        if line.starts_with("TEL") {
            continue;
        }
        assert!(after.contains(line), "{line:?} lost: {after}");
    }
    assert!(!after.contains("+1 555 0100"));
    assert!(after.contains("TEL;TYPE=CELL:+1 555 0199\r\n"), "{after}");
    assert!(after.contains("TITLE:Architect\r\n"), "{after}");
    assert_eq!(after.matches("END:VCARD").count(), 1);
}

#[tokio::test]
async fn a_change_on_the_server_is_never_written_over() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let (base, revision) = read(&env, id).await;
    let mut fields = base.clone();
    fields.title = "Architect".into();

    // Changed elsewhere after it was read: the server refuses (412).
    let elsewhere = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:rich-1\r\nFN:Mira Okafor-Lee\r\nN:Okafor-Lee;Mira;;;\r\nEND:VCARD\r\n";
    env.dav.put_item(&b.personal_path, "mira.vcf", elsewhere);
    let outcome = env
        .handle
        .update_contact(id, revision.clone(), base.clone(), fields.clone())
        .await
        .unwrap();
    let ContactWrite::Changed {
        contact: Some(newer),
        ..
    } = outcome
    else {
        panic!("not changed: {outcome:?}");
    };
    assert_eq!(newer.summary.name, "Mira Okafor-Lee");
    assert_eq!(
        on_server(&env, &b.personal_path, "mira.vcf").unwrap(),
        elsewhere
    );

    // An old revision is refused here, without asking the server.
    env.dav.clear_log();
    let outcome = env
        .handle
        .update_contact(id, revision, base, fields)
        .await
        .unwrap();
    assert!(
        matches!(outcome, ContactWrite::Changed { .. }),
        "{outcome:?}"
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_contact_gone_from_the_server_is_not_brought_back() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let (base, revision) = read(&env, id).await;
    let mut fields = base.clone();
    fields.title = "Architect".into();
    env.dav.delete_item(&b.personal_path, "mira.vcf");

    let outcome = env
        .handle
        .update_contact(id, revision, base, fields)
        .await
        .unwrap();
    assert!(
        matches!(
            outcome,
            ContactWrite::Changed { contact: None, .. } | ContactWrite::Gone
        ),
        "{outcome:?}"
    );
    assert!(on_server(&env, &b.personal_path, "mira.vcf").is_none());
}

#[tokio::test]
async fn read_only_books_and_old_cards_are_refused_before_any_write() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("old.vcf", OLD)]).await;
    env.dav.clear_log();
    let jonas = find(&env, "jonas").await;
    let contact = env.handle.contact(jonas).await.unwrap();
    assert_eq!(
        contact.editable,
        Err(crate::contacts::edit::NotEditable::ReadOnlyBook)
    );
    let base = ContactFields::of_card(contact.card.as_ref().unwrap());

    let refused = |r: Result<(), ErrorCode>| {
        assert_eq!(r.unwrap_err(), ErrorCode::Refused);
    };
    refused(
        env.handle
            .create_contact(b.team, ada())
            .await
            .map(drop)
            .map_err(code),
    );
    refused(
        env.handle
            .update_contact(
                jonas,
                contact.revision.clone().unwrap(),
                base.clone(),
                ada(),
            )
            .await
            .map(drop)
            .map_err(code),
    );
    refused(
        env.handle
            .delete_contacts(vec![jonas])
            .await
            .map(drop)
            .map_err(code),
    );
    let old = find(&env, "old card").await;
    let card = env.handle.contact(old).await.unwrap();
    assert_eq!(
        card.editable,
        Err(crate::contacts::edit::NotEditable::OldVersion)
    );
    let old_base = ContactFields::of_card(card.card.as_ref().unwrap());
    let mut changed = old_base.clone();
    changed.title = "New".into();
    refused(
        env.handle
            .update_contact(old, card.revision.unwrap(), old_base, changed)
            .await
            .map(drop)
            .map_err(code),
    );
    // A copy into the read-only book is refused too.
    refused(
        env.handle
            .copy_contact(old, b.team)
            .await
            .map(drop)
            .map_err(code),
    );
    assert!(writes(&env).is_empty(), "{:?}", writes(&env));
    // Nothing changed on the server.
    assert_eq!(
        on_server(&env, &b.team_path, "jonas.vcf").unwrap(),
        JONAS_CARD
    );
}

#[allow(clippy::needless_pass_by_value)] // the shape `map_err` takes
fn code(e: crate::error::MailError) -> ErrorCode {
    e.code
}

#[tokio::test]
async fn field_text_never_adds_lines_and_long_lines_are_folded() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[]).await;
    env.dav.clear_log();

    // A line end in a name is refused as a field problem; nothing is sent.
    let mut injected = ada();
    injected.given = "Eve\r\nEMAIL:evil@example.net".into();
    let outcome = env
        .handle
        .create_contact(b.personal, injected)
        .await
        .unwrap();
    let ContactWrite::Invalid(problems) = outcome else {
        panic!("not refused: {outcome:?}");
    };
    assert!(problems.iter().any(|p| p.field == "given"), "{problems:?}");
    assert!(writes(&env).is_empty());

    // A note keeps its line ends, escaped; a long one is folded at 75
    // octets on character boundaries.
    let mut fields = ada();
    fields.note = format!("First\nEND:VCARD\nBEGIN:VCARD\n{}", "é".repeat(200));
    saved(env.handle.create_contact(b.personal, fields).await.unwrap());
    let name = writes(&env)[0]
        .path
        .strip_prefix(&b.personal_path)
        .unwrap()
        .to_owned();
    let raw = on_server(&env, &b.personal_path, &name).unwrap();
    let text = String::from_utf8(raw.clone()).unwrap();
    let lines: Vec<&str> = text.split("\r\n").collect();
    assert_eq!(
        lines.iter().filter(|l| **l == "BEGIN:VCARD").count(),
        1,
        "{text}"
    );
    assert_eq!(
        lines.iter().filter(|l| **l == "END:VCARD").count(),
        1,
        "{text}"
    );
    assert!(
        text.contains("NOTE:First\\nEND:VCARD\\nBEGIN:VCARD\\n"),
        "{text}"
    );
    for line in raw.split(|b| *b == b'\n') {
        assert!(line.len() <= 76, "{} octets", line.len()); // 75 + CR
        assert!(std::str::from_utf8(line).is_ok());
    }
    // The note reads back whole.
    let id = find(&env, "lovelace").await;
    let (read_back, _) = read(&env, id).await;
    assert!(read_back.note.ends_with(&"é".repeat(200)));
}

#[tokio::test]
async fn limits_are_field_problems_or_refusals() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[]).await;
    env.dav.clear_log();

    let mut many = ada();
    many.emails = (0..500)
        .map(|i| FieldEntry {
            label: label(LabelKind::Other),
            value: format!("a{i}@example.org"),
        })
        .collect();
    let ContactWrite::Invalid(problems) =
        env.handle.create_contact(b.personal, many).await.unwrap()
    else {
        panic!("too many accepted");
    };
    assert!(
        problems.iter().any(|p| p.code == "too_many"),
        "{problems:?}"
    );

    let mut long = ada();
    long.note = "x".repeat(100_000);
    let ContactWrite::Invalid(problems) =
        env.handle.create_contact(b.personal, long).await.unwrap()
    else {
        panic!("too long accepted");
    };
    assert!(
        problems.iter().any(|p| p.code == "too_long"),
        "{problems:?}"
    );
    assert!(writes(&env).is_empty());

    let err = env
        .handle
        .delete_contacts(vec![DavItemId(1); 0])
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = env
        .handle
        .delete_contacts(
            (0..=i64::try_from(MAX_DELETE).unwrap())
                .map(DavItemId)
                .collect(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn delete_keeps_a_copy_that_restore_puts_back() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let (_, revision) = read(&env, id).await;
    env.dav.clear_log();

    let results = env.handle.delete_contacts(vec![id, id]).await.unwrap();
    assert_eq!(results.len(), 1);
    let DeleteOutcome::Deleted { copy } = results[0].outcome else {
        panic!("not deleted: {results:?}");
    };
    let deletes = writes(&env);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].method, "DELETE");
    assert_eq!(deletes[0].if_match.as_deref(), Some(revision.as_str()));
    assert!(on_server(&env, &b.personal_path, "mira.vcf").is_none());
    assert_eq!(
        env.handle.contact(id).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    let copies = env.handle.deleted_contacts().await.unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].id, copy);
    assert_eq!(copies[0].name, "Mira Okafor");
    assert_eq!(copies[0].book_name, "Personal");

    // Restore: written back byte for byte, only where nothing is.
    env.dav.clear_log();
    let restored = env.handle.restore_contacts(vec![copy]).await.unwrap();
    let RestoreOutcome::Restored {
        contact: Some(back),
    } = restored[0].outcome
    else {
        panic!("not restored: {restored:?}");
    };
    assert_eq!(writes(&env)[0].if_none_match.as_deref(), Some("*"));
    assert_eq!(on_server(&env, &b.personal_path, "mira.vcf").unwrap(), RICH);
    assert_eq!(env.handle.deleted_contacts().await.unwrap(), NO_COPIES);
    assert_eq!(find(&env, "mira").await, back);

    // Something at its address already: the copy stays, nothing is written over.
    let copy = match env.handle.delete_contacts(vec![back]).await.unwrap()[0].outcome {
        DeleteOutcome::Deleted { copy } => copy,
        ref other => panic!("{other:?}"),
    };
    env.dav.put_item(&b.personal_path, "mira.vcf", JONAS_CARD);
    let restored = env.handle.restore_contacts(vec![copy]).await.unwrap();
    assert_eq!(restored[0].outcome, RestoreOutcome::Exists);
    assert_eq!(
        on_server(&env, &b.personal_path, "mira.vcf").unwrap(),
        JONAS_CARD
    );
    assert_eq!(env.handle.deleted_contacts().await.unwrap().len(), 1);
    let account = env.account.id;
    let count = env
        .scope
        .db_for_tests()
        .read(move |s| s.deleted_count(account))
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn a_contact_changed_on_the_server_is_not_deleted() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let newer = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:rich-1\r\nFN:Mira Newer\r\nEND:VCARD\r\n";
    env.dav.put_item(&b.personal_path, "mira.vcf", newer);

    let results = env.handle.delete_contacts(vec![id]).await.unwrap();
    assert_eq!(results[0].outcome, DeleteOutcome::Changed);
    assert_eq!(
        on_server(&env, &b.personal_path, "mira.vcf").unwrap(),
        newer
    );
    assert_eq!(env.handle.deleted_contacts().await.unwrap(), NO_COPIES);
    // The newer version is stored now.
    assert_eq!(
        env.handle.contact(id).await.unwrap().summary.name,
        "Mira Newer"
    );
}

#[tokio::test]
async fn copy_and_export_work_from_read_only_books() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[]).await;
    let jonas = find(&env, "jonas").await;
    env.dav.clear_log();

    let copy = saved(env.handle.copy_contact(jonas, b.personal).await.unwrap());
    assert_eq!(copy.summary.book, b.personal);
    assert_eq!(copy.summary.name, "Jonas Berg");
    assert_ne!(copy.summary.id, jonas);
    let puts = writes(&env);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].if_none_match.as_deref(), Some("*"));
    let name = puts[0]
        .path
        .strip_prefix(&b.personal_path)
        .unwrap()
        .to_owned();
    let body = String::from_utf8(on_server(&env, &b.personal_path, &name).unwrap()).unwrap();
    assert!(body.contains("FN:Jonas Berg\r\n"));
    assert!(body.contains(&format!("UID:{}\r\n", name.trim_end_matches(".vcf"))));
    // The original is untouched.
    assert_eq!(
        on_server(&env, &b.team_path, "jonas.vcf").unwrap(),
        JONAS_CARD
    );

    // Export: the stored cards one after another; nothing asked of a server.
    env.dav.clear_log();
    let one = env
        .handle
        .export_contacts(ExportTarget::Contacts(vec![jonas]))
        .await
        .unwrap();
    assert_eq!((one.name.as_str(), one.count), ("Jonas Berg", 1));
    assert_eq!(one.vcard.as_bytes(), JONAS_CARD);
    let book = env
        .handle
        .export_contacts(ExportTarget::Book(b.personal))
        .await
        .unwrap();
    assert_eq!((book.name.as_str(), book.count), ("Personal", 1));
    assert!(env.dav.log().is_empty());
    let err = env
        .handle
        .export_contacts(ExportTarget::Contacts(Vec::new()))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn a_base_that_is_not_the_stored_card_writes_nothing() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let (base, revision) = read(&env, id).await;
    // A forged base: says the card had no number, so the "new" number
    // would seem added, and the title "already there".
    let mut forged = base.clone();
    forged.phones.clear();
    forged.title = "Chief".into();
    let mut fields = forged.clone();
    fields.note = "Hello".into();
    env.dav.clear_log();
    let outcome = env
        .handle
        .update_contact(id, revision.clone(), forged, fields)
        .await
        .unwrap();
    let ContactWrite::Changed {
        contact: Some(now),
        merged: Some(merged),
    } = outcome
    else {
        panic!("not refused: {outcome:?}");
    };
    assert!(env.dav.log().iter().all(|l| l.method != "PUT"));
    assert_eq!(on_server(&env, &b.personal_path, "mira.vcf").unwrap(), RICH);
    assert_eq!(now.revision.as_deref(), Some(revision.as_str()));
    // The merge keeps the stored card's number; the edits asked are on it.
    assert_eq!(merged.phones, base.phones);
    assert_eq!(merged.note, "Hello");
}

#[tokio::test]
async fn the_conflict_merge_is_saved_on_the_newer_version() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let (base, revision) = read(&env, id).await;
    let mut mine = base.clone();
    mine.title = "Architect".into();

    // Meanwhile on the server: a second number.
    let newer = String::from_utf8(RICH.to_vec()).unwrap().replace(
        "TEL;TYPE=CELL:+1 555 0100\r\n",
        "TEL;TYPE=CELL:+1 555 0100\r\nTEL;TYPE=HOME:+1 555 0300\r\n",
    );
    env.dav
        .put_item(&b.personal_path, "mira.vcf", newer.as_bytes());
    let outcome = env
        .handle
        .update_contact(id, revision, base, mine)
        .await
        .unwrap();
    let ContactWrite::Changed {
        contact: Some(now),
        merged: Some(merged),
    } = outcome
    else {
        panic!("not changed: {outcome:?}");
    };
    assert_eq!(merged.title, "Architect");
    assert_eq!(merged.phones.len(), 2);
    // Apply: the newer version is the base now.
    let fields = now.fields.unwrap().fields;
    let saved_now = saved(
        env.handle
            .update_contact(id, now.revision.unwrap(), fields, merged)
            .await
            .unwrap(),
    );
    assert!(saved_now.revision.is_some());
    let after = String::from_utf8(on_server(&env, &b.personal_path, "mira.vcf").unwrap()).unwrap();
    assert!(after.contains("TITLE:Architect\r\n"), "{after}");
    assert!(after.contains("TEL;TYPE=HOME:+1 555 0300\r\n"), "{after}");
    assert!(after.contains("TEL;TYPE=CELL:+1 555 0100\r\n"), "{after}");
}

#[tokio::test]
async fn a_contact_saved_but_not_kept_is_still_answered() {
    let limits = crate::EngineLimits {
        max_dav_items_per_account: 1,
        ..crate::EngineLimits::default()
    };
    let env = env_limits(DavState::default(), limits).await;
    let b = books(&env, &[]).await;
    let outcome = env.handle.create_contact(b.personal, ada()).await.unwrap();
    let ContactWrite::Saved {
        contact,
        kept: false,
        ..
    } = outcome
    else {
        panic!("kept: {outcome:?}");
    };
    assert_eq!(contact.summary.name, "Ada Lovelace");
    assert_eq!(contact.summary.id, DavItemId(0));
    assert_eq!(contact.summary.book, b.personal);
    assert_eq!(contact.book_name, "Personal");
    assert_eq!(
        contact.editable,
        Err(crate::contacts::edit::NotEditable::NotKept)
    );
    assert_eq!((contact.revision, contact.fields), (None, None));
    assert!(contact.card.is_ok());
    // It is on the server all the same.
    assert_eq!(writes(&env).iter().filter(|l| l.method == "PUT").count(), 1);
}

#[tokio::test]
async fn no_copy_no_delete() {
    let env = env(DavState::default()).await;
    let _b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let owner = OwnerId::local();
    let visible = vec![crate::store::Visible {
        account: env.account.id,
        host: "127.0.0.1".to_owned(),
    }];
    let db = env.scope.db_for_tests().clone();
    let (o, v) = (owner.clone(), visible.clone());
    let writable = db
        .call(move |s| s.writable_contact(&o, &v, id))
        .await
        .unwrap()
        .unwrap();
    // Copies of one request are never dropped for room: past the cap the
    // next copy is not kept.
    let (o, w) = (owner.clone(), writable.clone());
    let (kept, last) = db
        .call(move |s| {
            let mut first = None;
            let mut kept = 0;
            for _ in 0..crate::contacts::MAX_DELETED_PER_ACCOUNT {
                if let crate::store::KeptCopy::Kept(copy) =
                    s.keep_deleted_copy(&o, &w, 1_790_000_000, first)?
                {
                    first.get_or_insert(copy);
                    kept += 1;
                }
            }
            let last = s.keep_deleted_copy(&o, &w, 1_790_000_000, first)?;
            Ok((kept, last))
        })
        .await
        .unwrap();
    assert_eq!(kept, crate::contacts::MAX_DELETED_PER_ACCOUNT);
    assert!(matches!(last, crate::store::KeptCopy::NoRoom), "{last:?}");

    // A card no longer stored here has no copy: the delete is not sent.
    env.dav.clear_log();
    let (o, w) = (owner.clone(), writable.clone());
    db.call(move |s| s.remove_dav_item(&o, w.account, w.book, &w.host, &w.key))
        .await
        .unwrap();
    let (o, w) = (owner.clone(), writable.clone());
    let gone = db
        .call(move |s| s.keep_deleted_copy(&o, &w, 1_790_000_000, None))
        .await
        .unwrap();
    assert!(matches!(gone, crate::store::KeptCopy::NotHere), "{gone:?}");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_contact_already_gone_keeps_its_copy() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    env.dav.delete_item(&b.personal_path, "mira.vcf");
    let results = env.handle.delete_contacts(vec![id]).await.unwrap();
    let DeleteOutcome::Gone { copy: Some(copy) } = results[0].outcome else {
        panic!("{results:?}");
    };
    let deleted = env.handle.deleted_contacts().await.unwrap();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].id, copy);
    assert_eq!(
        env.handle.contact(id).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn old_copies_are_purged_by_the_contacts_sync() {
    let env = env(DavState::default()).await;
    let _b = books(&env, &[("mira.vcf", RICH)]).await;
    let id = find(&env, "mira").await;
    let owner = OwnerId::local();
    let visible = vec![crate::store::Visible {
        account: env.account.id,
        host: "127.0.0.1".to_owned(),
    }];
    let db = env.scope.db_for_tests().clone();
    let account = env.account.id;
    let long_ago = 1_000_000_000; // 2001
    db.call(move |s| {
        let w = s.writable_contact(&owner, &visible, id)?.unwrap();
        s.keep_deleted_copy(&owner, &w, long_ago, None)?;
        Ok(())
    })
    .await
    .unwrap();
    let count = || async { db.read(move |s| s.deleted_count(account)).await.unwrap() };
    assert_eq!(count().await, 1);
    sync_contacts_now(&env).await;
    assert_eq!(count().await, 0);
}

#[tokio::test]
async fn export_skips_cards_that_are_not_text() {
    let env = env(DavState::default()).await;
    let b = books(&env, &[("mira.vcf", RICH)]).await;
    // A card stored as bytes that are not UTF-8 (a server's answer is XML
    // text, so only a stored card from elsewhere could be).
    let latin1: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ren\xe9 Dupont\r\nEND:VCARD\r\n";
    let (account, book_id) = (env.account.id, b.personal);
    let href = format!("{}rene.vcf", b.personal_path);
    env.scope
        .db_for_tests()
        .call(move |s| {
            s.store_dav_items(
                &OwnerId::local(),
                account,
                book_id,
                "127.0.0.1",
                &[crate::store::NewItem {
                    href: &href,
                    key: &href,
                    etag: Some("\"rene-1\""),
                    raw: latin1,
                    index: &crate::store::ItemIndex::of(DavKind::Contacts, latin1),
                }],
                DavCaps {
                    collection: BIG,
                    account: BIG,
                    owner: BIG,
                },
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let book = env
        .handle
        .export_contacts(ExportTarget::Book(b.personal))
        .await
        .unwrap();
    assert_eq!((book.count, book.skipped), (1, 1));
    assert_eq!(book.vcard.as_bytes(), RICH);
    assert_eq!(book.name, "Personal");
}

#[test]
fn export_names_follow_the_file_name_rule() {
    use crate::contacts::export_file_stem;
    assert_eq!(export_file_stem("Mira Okafor"), "Mira Okafor");
    assert_eq!(export_file_stem("  "), "contacts");
    assert_eq!(export_file_stem("..."), "contacts");
    assert!(!export_file_stem("a/b\\c:d").contains(['/', '\\', ':']));
    assert!(!export_file_stem("CON").eq_ignore_ascii_case("con"));
    assert!(!export_file_stem("x.vcf").ends_with(".vcf.vcf"));
    assert!(export_file_stem(&"n".repeat(500)).len() < 300);
}
