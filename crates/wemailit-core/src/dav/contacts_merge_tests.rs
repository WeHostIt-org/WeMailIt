//! Contacts round five against the DAV fake: duplicates found and hidden,
//! contacts merged in order, a merge stopped half way and finished, and a
//! merge undone (`design/mockups/contact-lists-and-merge.html`, decisions 8
//! to 17).

use super::*;
use crate::contacts::merge::{
    MatchReason, MergeChoices, MergeRequest, MergeResult, MergeRun, StepKind, StepState, UndoState,
};
use crate::contacts::{ContactQuery, MergeMark};
use crate::dav::fake::Canned;
use crate::model::DavItemId;

const BEN: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ben-1\r\nFN:Ben Castillo\r\nN:Castillo;Ben;;;\r\nEMAIL:ben@castillo.example\r\nTEL:+1 415 555 0134\r\nEND:VCARD\r\n";
const BENJAMIN: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ben-2\r\nFN:Benjamin Castillo\r\nN:Castillo;Benjamin;;;\r\nORG:Northwind Traders\r\nEMAIL:Ben@Castillo.example\r\nEMAIL:ben@home.example\r\nX-SOCIAL:kept-as-written\r\nEND:VCARD\r\n";
const MIRA: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:mira-1\r\nFN:Mira Okafor\r\nEMAIL:mira@okafor.example\r\nEND:VCARD\r\n";
/// An Apple list naming Benjamin.
const FAMILY: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:family-1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Family\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ben-2\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:mira-1\r\nEND:VCARD\r\n";
/// Jonas again, in the read-only book, with a company.
const JONAS_TEAM: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:jonas-t\r\nFN:Ben Castillo\r\nORG:Team Office\r\nEMAIL:ben.office@castillo.example\r\nEND:VCARD\r\n";

struct Books {
    personal: String,
    team: String,
}

/// "Personal" (writable) with Ben, Benjamin, Mira and Family; "Team"
/// (read-only) with another Ben Castillo.
async fn books(env: &Env) -> Books {
    let personal = env
        .dav
        .add_collection(DavKind::Contacts, "personal", "Personal");
    let team = env.dav.add_collection(DavKind::Contacts, "team", "Team");
    env.dav.with(|s| {
        s.collections
            .iter_mut()
            .find(|c| c.path == team)
            .unwrap()
            .read_only = true;
    });
    for (name, card) in [
        ("ben.vcf", BEN),
        ("benjamin.vcf", BENJAMIN),
        ("mira.vcf", MIRA),
        ("family.vcf", FAMILY),
    ] {
        env.dav.put_item(&personal, name, card);
    }
    env.dav.put_item(&team, "office.vcf", JONAS_TEAM);
    sync_contacts_now(env).await;
    Books { personal, team }
}

/// The contact whose first address is `email` (or, without one, named
/// `email`).
async fn find(env: &Env, email: &str) -> DavItemId {
    let page = env
        .handle
        .contacts(ContactQuery {
            limit: 50,
            ..ContactQuery::default()
        })
        .await
        .unwrap();
    let found: Vec<_> = page
        .items
        .iter()
        .filter(|c| c.email.as_deref().unwrap_or(&c.name) == email)
        .collect();
    assert_eq!(found.len(), 1, "{email}: {page:?}");
    found[0].id
}

/// Ben and Benjamin.
async fn people(env: &Env) -> (DavItemId, DavItemId) {
    (
        find(env, "ben@castillo.example").await,
        find(env, "Ben@Castillo.example").await,
    )
}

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

fn text(body: &[u8]) -> String {
    String::from_utf8(body.to_vec()).unwrap()
}

/// The writes logged as (method, item name, If-Match, If-None-Match).
fn writes(env: &Env) -> Vec<(String, String, Option<String>, Option<String>)> {
    env.dav
        .log()
        .into_iter()
        .filter(|l| matches!(l.method.as_str(), "PUT" | "DELETE"))
        .map(|l| {
            let name = l.path.rsplit('/').next().unwrap_or_default().to_owned();
            (l.method, name, l.if_match, l.if_none_match)
        })
        .collect()
}

/// A request keeping `keep` with the versions stored now.
async fn request(env: &Env, keep: DavItemId, others: &[DavItemId]) -> MergeRequest {
    let mut revisions = Vec::new();
    for id in std::iter::once(&keep).chain(others) {
        let card = env.handle.contact(*id).await.unwrap();
        revisions.push((*id, card.revision.unwrap()));
    }
    MergeRequest {
        keep,
        others: others.to_vec(),
        revisions,
        choices: MergeChoices::default(),
        copy_only: false,
    }
}

fn run(result: MergeResult) -> MergeRun {
    match result {
        MergeResult::Run(run) => run,
        other => panic!("not run: {other:?}"),
    }
}

fn steps(run: &MergeRun) -> Vec<(StepKind, StepState)> {
    run.steps.iter().map(|s| (s.kind, s.state)).collect()
}

#[tokio::test]
async fn duplicates_are_found_hidden_and_shown_again() {
    let env = env(DavState::default()).await;
    books(&env).await;
    let (ben, benjamin) = people(&env).await;
    env.dav.clear_log();

    let found = env
        .handle
        .contact_duplicates(env.account.id, false, None)
        .await
        .unwrap();
    // One contact's groups (the card's line), found by a few indexed
    // lookups: the people sharing a value with it (Benjamin shares the
    // address with Ben; the Team's Ben Castillo shares only Ben's name).
    let near = env
        .handle
        .contact_duplicates(env.account.id, false, Some(benjamin))
        .await
        .unwrap();
    assert_eq!(near.groups.len(), 1, "{near:?}");
    let near_ids: Vec<_> = near.groups[0]
        .contacts
        .iter()
        .map(|c| c.summary.id)
        .collect();
    assert_eq!(near_ids, [ben, benjamin]);
    let of_ben = env
        .handle
        .contact_duplicates(env.account.id, false, Some(ben))
        .await
        .unwrap();
    assert_eq!(of_ben.groups, found.groups, "{of_ben:?}");
    // Ben and Benjamin share an address; the Team Ben Castillo shares the
    // name with Ben (one group: joined by both).
    assert_eq!(found.groups.len(), 1, "{found:?}");
    let group = &found.groups[0];
    assert_eq!(group.reason, MatchReason::Email);
    assert!(!group.hidden);
    let ids: Vec<_> = group.contacts.iter().map(|c| c.summary.id).collect();
    assert!(ids.contains(&ben) && ids.contains(&benjamin), "{ids:?}");
    assert_eq!(found.hidden, 0);
    assert!(found.compared >= 4, "{found:?}");
    assert!(
        env.dav.log().is_empty(),
        "duplicates are found from what is stored"
    );

    // Not The Same Person: every pair of the group is hidden.
    let all = ids.clone();
    let hidden = env.handle.hide_duplicates(all.clone(), true).await.unwrap();
    assert_eq!(hidden as usize, all.len() * (all.len() - 1) / 2);
    let found = env
        .handle
        .contact_duplicates(env.account.id, false, None)
        .await
        .unwrap();
    assert!(found.groups.is_empty(), "{found:?}");
    assert_eq!(found.hidden, 1);
    let shown = env
        .handle
        .contact_duplicates(env.account.id, true, None)
        .await
        .unwrap();
    assert_eq!(shown.groups.len(), 1);
    assert!(shown.groups[0].hidden);
    assert!(env.dav.log().is_empty(), "never written to a card");

    // Shown again.
    env.handle.hide_duplicates(all, false).await.unwrap();
    let found = env
        .handle
        .contact_duplicates(env.account.id, false, None)
        .await
        .unwrap();
    assert_eq!(found.groups.len(), 1);
    assert_eq!(found.hidden, 0);

    // One contact alone, or a list, is refused.
    assert!(env.handle.hide_duplicates(vec![ben], true).await.is_err());
}

#[tokio::test]
async fn a_merge_saves_the_kept_contact_then_the_lists_then_deletes_and_undoes() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;

    let preview = env.handle.merge_preview(vec![benjamin, ben]).await.unwrap();
    assert_eq!(preview.blocked, None);
    assert_eq!(preview.sides.len(), 2);
    let lists: Vec<_> = preview.sides[0]
        .lists
        .iter()
        .map(|l| l.name.as_str())
        .collect();
    assert_eq!(lists, ["Family"], "Benjamin's lists");
    env.dav.clear_log();

    let mut req = request(&env, ben, &[benjamin]).await;
    req.choices.company = Some(benjamin);
    let done = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(done.finished, "{done:?}");
    assert_eq!(
        steps(&done),
        [
            (StepKind::Copies, StepState::Done),
            (StepKind::Save, StepState::Done),
            (StepKind::List, StepState::Done),
            (StepKind::Delete, StepState::Done),
        ]
    );
    assert_eq!(done.unknown_added, 1, "X-SOCIAL added");
    let w = writes(&env);
    assert_eq!(w.len(), 3, "{w:?}");
    assert_eq!((w[0].0.as_str(), w[0].1.as_str()), ("PUT", "ben.vcf"));
    assert!(w[0].2.is_some(), "only over the version shown");
    assert_eq!((w[1].0.as_str(), w[1].1.as_str()), ("PUT", "family.vcf"));
    assert!(w[1].2.is_some());
    assert_eq!(
        (w[2].0.as_str(), w[2].1.as_str()),
        ("DELETE", "benjamin.vcf")
    );
    assert!(w[2].2.is_some());

    let kept = text(&on_server(&env, &b.personal, "ben.vcf").unwrap());
    for line in [
        "UID:ben-1\r\n",
        "FN:Ben Castillo\r\n",
        "ORG:Northwind Traders\r\n",
        "ben@home.example",
        "X-SOCIAL:kept-as-written\r\n",
    ] {
        assert!(kept.contains(line), "{line:?} missing: {kept}");
    }
    assert_eq!(kept.matches("astillo.example").count(), 1, "{kept}");
    let family = text(&on_server(&env, &b.personal, "family.vcf").unwrap());
    assert!(family.contains("urn:uuid:ben-1"), "{family}");
    assert!(!family.contains("urn:uuid:ben-2"), "{family}");
    assert!(family.contains("urn:uuid:mira-1"), "{family}");
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_none());
    let contact = done.contact.unwrap();
    assert_eq!(contact.summary.id, ben);

    // Under Recently Deleted: Benjamin (restorable) and Ben as he was.
    let copies = env.handle.deleted_contacts().await.unwrap();
    assert_eq!(copies.len(), 2, "{copies:?}");
    let merge = done.merge;
    let mark = |name: &str| copies.iter().find(|c| c.name == name).unwrap().merge;
    assert_eq!(
        mark("Benjamin Castillo"),
        Some(MergeMark {
            merge,
            kept: false,
            unfinished: false
        })
    );
    assert_eq!(
        mark("Ben Castillo"),
        Some(MergeMark {
            merge,
            kept: true,
            unfinished: false
        })
    );

    // Undo: each part put back over what the merge wrote.
    env.dav.clear_log();
    let undone = env.handle.undo_merge(merge).await.unwrap();
    assert!(
        undone.parts.iter().all(|p| p.state == UndoState::Restored),
        "{undone:?}"
    );
    let w = writes(&env);
    assert_eq!(w.len(), 3, "{w:?}");
    assert_eq!(w[0].1, "benjamin.vcf");
    assert_eq!(w[0].3.as_deref(), Some("*"), "only where nothing is");
    assert!(w[1].2.is_some() && w[2].2.is_some(), "{w:?}");
    assert_eq!(on_server(&env, &b.personal, "ben.vcf").unwrap(), BEN);
    assert_eq!(on_server(&env, &b.personal, "family.vcf").unwrap(), FAMILY);
    assert_eq!(
        on_server(&env, &b.personal, "benjamin.vcf").unwrap(),
        BENJAMIN
    );
    assert_eq!(env.handle.deleted_contacts().await.unwrap().len(), 0);
    find(&env, "Ben@Castillo.example").await;
    // Undone once only.
    assert!(env.handle.undo_merge(merge).await.is_err());
}

#[tokio::test]
async fn a_contact_changed_on_the_server_merges_nothing() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    // Someone else changes Ben before the merge is written.
    let newer = text(BEN).replace("END:VCARD", "NOTE:Changed elsewhere\r\nEND:VCARD");
    env.dav.put_item(&b.personal, "ben.vcf", newer.as_bytes());
    env.dav.clear_log();

    let result = env.handle.merge_contacts(req).await.unwrap();
    let MergeResult::Changed(now) = result else {
        panic!("not changed: {result:?}");
    };
    assert_eq!(now.len(), 2);
    let w = writes(&env);
    assert_eq!(w.len(), 1, "one refused PUT only: {w:?}");
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_some());
    assert!(
        env.handle.deleted_contacts().await.unwrap().is_empty(),
        "the copies go again"
    );

    // A version older than the one stored is answered at once.
    let mut stale = request(&env, ben, &[benjamin]).await;
    stale.revisions[0].1 = "\"old\"".into();
    env.dav.clear_log();
    assert!(matches!(
        env.handle.merge_contacts(stale).await.unwrap(),
        MergeResult::Changed(_)
    ));
    assert_eq!(writes(&env).len(), 0);
}

#[tokio::test]
async fn a_merge_stopped_half_way_is_finished_or_undone() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    let delete_path = format!("{}benjamin.vcf", b.personal);
    env.dav.canned("DELETE", &delete_path, Canned::status(503));

    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished);
    assert_eq!(
        steps(&half).last(),
        Some(&(StepKind::Delete, StepState::Unavailable))
    );
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_some());
    // Only Ben's earlier version is offered (Benjamin is not deleted yet).
    let copies = env.handle.deleted_contacts().await.unwrap();
    assert_eq!(copies.len(), 1, "{copies:?}");
    // Offered with Try Again as well as Undo Merge (review L1).
    assert!(copies[0].merge.is_some_and(|m| m.kept && m.unfinished));

    // Try The Last Step Again.
    env.dav.with(|s| s.canned.clear());
    let finished = run(env.handle.finish_merge(half.merge).await.unwrap());
    assert!(finished.finished, "{finished:?}");
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_none());
    assert_eq!(env.handle.deleted_contacts().await.unwrap().len(), 2);

    // Ben changed after the merge: Undo puts Benjamin back and leaves Ben,
    // his earlier version kept as an ordinary copy.
    let newer = text(&on_server(&env, &b.personal, "ben.vcf").unwrap())
        .replace("END:VCARD", "NOTE:Changed after\r\nEND:VCARD");
    env.dav.put_item(&b.personal, "ben.vcf", newer.as_bytes());
    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    let state = |kind: StepKind| {
        undone
            .parts
            .iter()
            .find(|p| p.kind == kind)
            .map(|p| p.state)
    };
    assert_eq!(state(StepKind::Delete), Some(UndoState::Restored));
    assert_eq!(state(StepKind::Save), Some(UndoState::Changed));
    assert_eq!(
        text(&on_server(&env, &b.personal, "ben.vcf").unwrap()),
        newer
    );
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_some());
    let copies = env.handle.deleted_contacts().await.unwrap();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(copies[0].name, "Ben Castillo");
    assert_eq!(copies[0].merge, None, "released as an ordinary copy");
}

/// The next `method` of `path` is applied by the server, but its answer is
/// lost (`503`).
fn lose(env: &Env, method: &str, path: &str) {
    env.dav
        .with(|s| s.lose_answer.push((method.to_owned(), path.to_owned())));
}

/// Every card is as it was before the merge, and no copy is left behind.
async fn all_back(env: &Env, b: &Books) {
    assert_eq!(on_server(env, &b.personal, "ben.vcf").unwrap(), BEN);
    assert_eq!(
        on_server(env, &b.personal, "benjamin.vcf").unwrap(),
        BENJAMIN
    );
    assert_eq!(on_server(env, &b.personal, "family.vcf").unwrap(), FAMILY);
    let copies = env.handle.deleted_contacts().await.unwrap();
    assert!(copies.is_empty(), "{copies:?}");
}

/// Review H1: the delete of Benjamin reaches the server and is applied, but
/// its answer is lost. Undo reads the server first and puts Benjamin back;
/// nothing is lost, and Try Again afterwards has nothing to do.
#[tokio::test]
async fn a_delete_applied_but_not_answered_is_undone_without_loss() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    lose(&env, "DELETE", &format!("{}benjamin.vcf", b.personal));

    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished);
    assert_eq!(
        steps(&half).last(),
        Some(&(StepKind::Delete, StepState::Unavailable))
    );
    assert!(
        on_server(&env, &b.personal, "benjamin.vcf").is_none(),
        "the server did delete it"
    );

    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    assert!(
        undone.parts.iter().all(|p| p.state == UndoState::Restored),
        "{undone:?}"
    );
    all_back(&env, &b).await;
    assert!(env.handle.finish_merge(half.merge).await.is_err());
    all_back(&env, &b).await;
}

/// Review H1, the other order: Try Again sees the delete happened (nothing
/// is sent twice), then Undo puts everything back.
#[tokio::test]
async fn a_delete_applied_but_not_answered_is_finished_then_undone() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    lose(&env, "DELETE", &format!("{}benjamin.vcf", b.personal));
    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished);

    env.dav.clear_log();
    let finished = run(env.handle.finish_merge(half.merge).await.unwrap());
    assert!(finished.finished, "{finished:?}");
    assert!(writes(&env).is_empty(), "read back, not sent again");
    assert_eq!(env.handle.deleted_contacts().await.unwrap().len(), 2);

    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    assert!(
        undone.parts.iter().all(|p| p.state == UndoState::Restored),
        "{undone:?}"
    );
    all_back(&env, &b).await;
}

/// Review H1: the save of Ben is applied but its answer is lost. Try Again
/// recognises the merged card on the server (no 412 for ever) and goes on;
/// Undo then puts everything back.
#[tokio::test]
async fn a_save_applied_but_not_answered_is_recognised_then_undone() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    lose(&env, "PUT", &format!("{}ben.vcf", b.personal));

    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished);
    assert_eq!(
        steps(&half).get(1),
        Some(&(StepKind::Save, StepState::Unavailable))
    );
    assert!(text(&on_server(&env, &b.personal, "ben.vcf").unwrap()).contains("ben@home.example"));

    env.dav.clear_log();
    let finished = run(env.handle.finish_merge(half.merge).await.unwrap());
    assert!(finished.finished, "{finished:?}");
    let w = writes(&env);
    assert!(
        w.iter().all(|x| x.1 != "ben.vcf"),
        "Ben not written twice: {w:?}"
    );
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_none());

    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    assert!(
        undone.parts.iter().all(|p| p.state == UndoState::Restored),
        "{undone:?}"
    );
    all_back(&env, &b).await;
}

/// Review H1, the other order: Undo right after the lost answer puts Ben
/// back; Benjamin and the list were never touched, and are seen to be there
/// as they were before their copies go.
#[tokio::test]
async fn a_save_applied_but_not_answered_is_undone_first() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    lose(&env, "PUT", &format!("{}ben.vcf", b.personal));
    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished);

    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    let state = |kind: StepKind| {
        undone
            .parts
            .iter()
            .find(|p| p.kind == kind)
            .map(|p| p.state)
    };
    assert_eq!(state(StepKind::Save), Some(UndoState::Restored));
    assert_eq!(state(StepKind::Delete), Some(UndoState::Untouched));
    assert_eq!(state(StepKind::List), Some(UndoState::Untouched));
    all_back(&env, &b).await;
    assert!(env.handle.finish_merge(half.merge).await.is_err());
    all_back(&env, &b).await;
}

/// Review H1: when the server cannot be read, Undo removes no copy.
#[tokio::test]
async fn undo_keeps_every_copy_while_the_server_cannot_be_read() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    lose(&env, "DELETE", &format!("{}benjamin.vcf", b.personal));
    let half = run(env.handle.merge_contacts(req).await.unwrap());
    env.dav.canned("REPORT", &b.personal, Canned::status(503));
    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    assert!(
        undone
            .parts
            .iter()
            .all(|p| p.state == UndoState::Unavailable),
        "{undone:?}"
    );
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_none());
    // Try Again is refused once Undo started; Undo Merge goes on later.
    assert!(env.handle.finish_merge(half.merge).await.is_err());
    env.dav.with(|s| s.canned.clear());
    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    assert!(
        undone.parts.iter().all(|p| p.state == UndoState::Restored),
        "{undone:?}"
    );
    all_back(&env, &b).await;
}

/// Review M1: two operations on one merge at once: the second is told the
/// merge is in progress, and nothing is lost.
#[tokio::test]
async fn one_operation_runs_on_a_merge_at_a_time() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    let delete_path = format!("{}benjamin.vcf", b.personal);
    env.dav.canned("DELETE", &delete_path, Canned::status(503));
    let half = run(env.handle.merge_contacts(req).await.unwrap());
    env.dav.canned(
        "DELETE",
        &delete_path,
        Canned {
            status: 503,
            delay: Some(std::time::Duration::from_millis(1500)),
            ..Canned::default()
        },
    );
    let (finish, undo) = tokio::join!(env.handle.finish_merge(half.merge), async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        env.handle.undo_merge(half.merge).await
    });
    assert!(finish.is_ok(), "{finish:?}");
    let busy = undo.unwrap_err();
    assert_eq!(busy.code, crate::error::ErrorCode::Busy, "{busy:?}");
    env.dav.with(|s| s.canned.clear());
    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    assert!(
        undone
            .parts
            .iter()
            .all(|p| matches!(p.state, UndoState::Restored | UndoState::Untouched)),
        "{undone:?}"
    );
    all_back(&env, &b).await;
}

/// Recheck: the list's save is applied but its answer is lost. Try Again
/// recognises the list as the merge wrote it (it is not written twice), and
/// Undo then puts everything back.
#[tokio::test]
async fn a_list_save_applied_but_not_answered_is_recognised_then_undone() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    lose(&env, "PUT", &format!("{}family.vcf", b.personal));

    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished, "{half:?}");
    assert!(
        steps(&half).contains(&(StepKind::List, StepState::Unavailable)),
        "{half:?}"
    );
    let family = text(&on_server(&env, &b.personal, "family.vcf").unwrap());
    assert!(family.contains("urn:uuid:ben-1"), "the server did save it");
    assert!(
        on_server(&env, &b.personal, "benjamin.vcf").is_some(),
        "nothing deleted while a list is not known to be saved"
    );

    env.dav.clear_log();
    let finished = run(env.handle.finish_merge(half.merge).await.unwrap());
    assert!(finished.finished, "{finished:?}");
    let w = writes(&env);
    assert!(
        w.iter().all(|x| x.1 != "family.vcf" && x.1 != "ben.vcf"),
        "not written twice: {w:?}"
    );
    assert!(on_server(&env, &b.personal, "benjamin.vcf").is_none());

    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    assert!(
        undone.parts.iter().all(|p| p.state == UndoState::Restored),
        "{undone:?}"
    );
    all_back(&env, &b).await;
}

/// Recheck, the other order: Undo right after the lost list answer puts the
/// list and Ben back; Benjamin was never deleted.
#[tokio::test]
async fn a_list_save_applied_but_not_answered_is_undone_first() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    lose(&env, "PUT", &format!("{}family.vcf", b.personal));
    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished);

    let undone = env.handle.undo_merge(half.merge).await.unwrap();
    let state = |kind: StepKind| {
        undone
            .parts
            .iter()
            .find(|p| p.kind == kind)
            .map(|p| p.state)
    };
    assert_eq!(state(StepKind::Save), Some(UndoState::Restored));
    assert_eq!(state(StepKind::List), Some(UndoState::Restored));
    assert_eq!(state(StepKind::Delete), Some(UndoState::Untouched));
    all_back(&env, &b).await;
    assert!(env.handle.finish_merge(half.merge).await.is_err());
}

/// Recheck: Undo's own restore of Benjamin is applied but its answer is
/// lost. That part is not known, so its copy stays; Undo again sees Benjamin
/// back as he was and finishes without writing him twice.
#[tokio::test]
async fn an_undo_restore_applied_but_not_answered_is_recognised() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let (ben, benjamin) = people(&env).await;
    let req = request(&env, ben, &[benjamin]).await;
    let done = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(done.finished, "{done:?}");

    lose(&env, "PUT", &format!("{}benjamin.vcf", b.personal));
    let first = env.handle.undo_merge(done.merge).await.unwrap();
    let state = |undone: &crate::contacts::merge::MergeUndo, kind: StepKind| {
        undone
            .parts
            .iter()
            .find(|p| p.kind == kind)
            .map(|p| p.state)
    };
    assert_eq!(
        state(&first, StepKind::Delete),
        Some(UndoState::Unavailable),
        "{first:?}"
    );
    assert_eq!(
        on_server(&env, &b.personal, "benjamin.vcf").unwrap(),
        BENJAMIN,
        "the server did put him back"
    );
    let copies = env.handle.deleted_contacts().await.unwrap();
    assert!(
        copies.iter().any(|c| c.name == "Benjamin Castillo"),
        "his copy stays while not known: {copies:?}"
    );
    assert!(env.handle.finish_merge(done.merge).await.is_err());

    env.dav.clear_log();
    let second = env.handle.undo_merge(done.merge).await.unwrap();
    assert!(
        second.parts.iter().all(|p| p.state == UndoState::Restored),
        "{second:?}"
    );
    let w = writes(&env);
    assert!(
        w.iter().all(|x| x.1 != "benjamin.vcf"),
        "not written twice: {w:?}"
    );
    all_back(&env, &b).await;
}

/// Reviews M4 and M5: a list of the merged-away contact's own (other) book
/// names the kept contact by the address it used; a SOGo list keeps the
/// address of its line; a member with no address to point to stays as it
/// was, and the list is said not to be changed.
#[tokio::test]
async fn lists_of_another_book_keep_their_addresses_and_never_lose_a_member() {
    // Benjamin's twin in Other, a SOGo list naming it at his home address,
    // an Apple list naming it by UID, and Nobody (no address) with a list.
    const TWIN: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:twin-1\r\nFN:Ben Castillo\r\nEMAIL:ben@home.example\r\nEMAIL:ben@castillo.example\r\nEND:VCARD\r\n";
    const SOGO: &[u8] = b"BEGIN:VLIST\r\nUID:club.vlf\r\nVERSION:1.0\r\nFN:Club\r\nCARD;EMAIL=Ben@Home.example;FN=Ben:twin.vcf\r\nEND:VLIST\r\n";
    const APPLE: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:team-1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Team\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:twin-1\r\nEND:VCARD\r\n";
    const NOBODY: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:nobody-1\r\nFN:Nobody Here\r\nTEL:+44 20 7946 0181\r\nEND:VCARD\r\n";
    const QUIET: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:quiet-1\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Quiet\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:nobody-1\r\nEND:VCARD\r\n";
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let other = env.dav.add_collection(DavKind::Contacts, "other", "Other");
    for (name, card) in [
        ("twin.vcf", TWIN),
        ("club.vlf", SOGO),
        ("team.vcf", APPLE),
        ("nobody.vcf", NOBODY),
        ("quiet.vcf", QUIET),
    ] {
        env.dav.put_item(&other, name, card);
    }
    sync_contacts_now(&env).await;
    let ben = find(&env, "ben@castillo.example").await;
    let page = env
        .handle
        .contacts(ContactQuery {
            limit: 50,
            ..ContactQuery::default()
        })
        .await
        .unwrap();
    let twin = page
        .items
        .iter()
        .find(|c| c.email.as_deref() == Some("ben@home.example"))
        .unwrap()
        .id;
    let nobody = page
        .items
        .iter()
        .find(|c| c.name == "Nobody Here")
        .unwrap()
        .id;

    // The last delete's answer is lost, so Try Again finishes the merge
    // (recheck L-c: its result still names the list skipped the first time).
    lose(&env, "DELETE", &format!("{other}nobody.vcf"));
    let req = request(&env, ben, &[twin, nobody]).await;
    let half = run(env.handle.merge_contacts(req).await.unwrap());
    assert!(!half.finished, "{half:?}");
    let skipped = |run: &MergeRun| -> Vec<(String, Option<crate::contacts::merge::StepReason>)> {
        run.steps
            .iter()
            .filter(|s| s.state == StepState::Skipped)
            .map(|s| (s.name.clone(), s.reason))
            .collect()
    };
    let quiet = vec![(
        "Quiet".to_owned(),
        Some(crate::contacts::merge::StepReason::NoAddress),
    )];
    assert_eq!(skipped(&half), quiet);
    let done = run(env.handle.finish_merge(half.merge).await.unwrap());
    assert!(done.finished, "{done:?}");
    assert_eq!(skipped(&done), quiet, "{done:?}");
    // The SOGo list sends to the same address, now by address.
    let club = text(&on_server(&env, &other, "club.vlf").unwrap());
    assert!(club.contains("EMAIL=\"ben@home.example\""), "{club}");
    assert!(!club.contains("twin.vcf"), "{club}");
    // The Apple list names the same first address the twin had.
    let team = text(&on_server(&env, &other, "team.vcf").unwrap());
    assert!(team.contains("mailto:ben@home.example"), "{team}");
    assert!(!team.contains("twin-1"), "{team}");
    // Quiet keeps its member: nothing replaces it.
    assert_eq!(on_server(&env, &other, "quiet.vcf").unwrap(), QUIET);
    assert!(on_server(&env, &b.personal, "ben.vcf").is_some());
}

#[tokio::test]
async fn read_only_contacts_are_not_merged_but_their_details_can_be_copied() {
    let env = env(DavState::default()).await;
    let b = books(&env).await;
    let ben = find(&env, "ben@castillo.example").await;
    let office = find(&env, "ben.office@castillo.example").await;

    let preview = env.handle.merge_preview(vec![ben, office]).await.unwrap();
    assert_eq!(
        preview.blocked,
        Some(crate::contacts::merge::MergeBlock::ReadOnly)
    );
    assert_eq!(preview.keep, ben, "the writable one is kept");

    let req = request(&env, ben, &[office]).await;
    env.dav.clear_log();
    assert!(env.handle.merge_contacts(req.clone()).await.is_err());
    assert_eq!(writes(&env).len(), 0);

    // Copy Details Into Ben: Ben only is written; Office stays.
    let copied = run(env
        .handle
        .merge_contacts(MergeRequest {
            copy_only: true,
            ..req
        })
        .await
        .unwrap());
    assert!(copied.finished);
    assert!(steps(&copied).iter().all(|s| s.0 != StepKind::Delete));
    let w = writes(&env);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].1, "ben.vcf");
    let kept = text(&on_server(&env, &b.personal, "ben.vcf").unwrap());
    assert!(kept.contains("ben.office@castillo.example"), "{kept}");
    assert!(on_server(&env, &b.team, "office.vcf").is_some());

    // A list is never merged.
    let family = find(&env, "Family").await;
    assert!(env.handle.merge_preview(vec![ben, family]).await.is_err());
}
