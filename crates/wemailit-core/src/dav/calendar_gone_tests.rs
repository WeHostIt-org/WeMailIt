//! Calendars that discovery no longer lists, against the DAV fake
//! ([`crate::dav::GONE_KEEP_SECS`], the owner's decision of 2026-12-05), as
//! address books (`contacts_gone_tests`): kept with their events but hidden
//! (calendar list, week, details, export, busy times, showing and hiding),
//! never synced or asked of the server; back at once with the same id and
//! events when listed again, then fetched afresh (the fake, as `SOGo`,
//! numbers a new calendar's `ETag`s and tokens from the start again); never
//! marked by a failed discovery.

use super::*;
use crate::calendar::freebusy::FreeBusyQuery;
use crate::calendar::CalendarOutcome;

const STANDUP_CHANGED: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:holiday\r\nDTSTART;VALUE=DATE:20250107\r\nSUMMARY:Team Day (moved)\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

/// When calendar `id` went, if it is gone (`Err`: no such row).
async fn gone_at(env: &Env, id: DavCollectionId) -> crate::error::Result<Option<i64>> {
    env.scope.db_for_tests().call(move |s| s.gone_at(id)).await
}

/// The calendars listed for the account: (id, name).
async fn listed(env: &Env) -> Vec<(DavCollectionId, String)> {
    env.handle.calendars().await.unwrap().accounts[0]
        .calendars
        .iter()
        .map(|c| (c.id, c.name.clone()))
        .collect()
}

/// The titles of the week's events, sorted.
async fn titles(env: &Env) -> Vec<String> {
    let mut out: Vec<String> = week_ids(env).await.into_iter().map(|o| o.0).collect();
    out.sort();
    out.dedup();
    out
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_calendar_gone_from_the_server_is_hidden_then_back_and_fetched_afresh() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let team = env.dav.add_collection(DavKind::Calendar, "team", "Team");
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    env.dav.put_item(&team, "holiday.ics", HOLIDAY_ICS);
    assert!(matches!(
        sync_calendars_now(&env).await,
        CalendarOutcome::Synced { calendars: 2, .. }
    ));
    let team_id = env.calendar(&team).await;
    assert_eq!(
        titles(&env).await,
        ["Stand-up", "Stand-up (moved)", "Team Day"]
    );
    let day = week_ids(&env)
        .await
        .into_iter()
        .find(|o| o.0 == "Team Day")
        .unwrap()
        .1;
    let day = crate::model::CalendarEventId(day);

    // Team is deleted on the server: the next sync keeps it, hidden.
    env.dav.with(|s| s.collections.retain(|c| c.path != team));
    assert!(matches!(
        sync_calendars_now(&env).await,
        CalendarOutcome::Synced { calendars: 1, .. }
    ));
    assert!(gone_at(&env, team_id).await.unwrap().is_some());
    assert_eq!(titles(&env).await, ["Stand-up", "Stand-up (moved)"]);
    assert_eq!(listed(&env).await.len(), 1);
    // Every way in is "not found", and nothing is asked of the server.
    env.dav.clear_log();
    for err in [
        env.handle.calendar_event(day).await.unwrap_err(),
        env.handle.export_calendar(team_id, None).await.unwrap_err(),
        env.handle
            .set_calendar_shown(team_id, false)
            .await
            .unwrap_err(),
        env.handle
            .calendar_free_busy(FreeBusyQuery {
                calendar: team_id,
                people: vec!["sam@example.org".into()],
                from: 1_736_121_600,
                to: 1_736_121_600 + 86_400,
            })
            .await
            .unwrap_err(),
        env.handle
            .dav_items(team_id, Paging::default())
            .await
            .unwrap_err(),
        env.handle
            .set_dav_collection_shown(team_id, true)
            .await
            .unwrap_err(),
        env.handle.sync_dav_collection(team_id).await.unwrap_err(),
    ] {
        assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
    }
    assert!(env.dav.log().is_empty(), "nothing asked of the server");

    // Made again at the same path, with a changed event under the same name
    // and the same version numbers (so the same `ETag` and token as before).
    let again = env.dav.add_collection(DavKind::Calendar, "team", "Team");
    assert_eq!(again, team);
    env.dav.put_item(&team, "holiday.ics", STANDUP_CHANGED);
    // Discovery alone brings it back at once, with its id and events.
    let DavDiscovery::Found { collections, .. } = env.discover(DavKind::Calendar).await else {
        panic!("none found");
    };
    assert!(collections.iter().any(|c| c.id == team_id));
    assert_eq!(gone_at(&env, team_id).await.unwrap(), None);
    assert_eq!(
        titles(&env).await,
        ["Stand-up", "Stand-up (moved)", "Team Day"]
    );
    assert_eq!(
        env.handle.calendar_event(day).await.unwrap().summary,
        "Team Day"
    );
    // Its next sync fetches every item again: the changed one arrives.
    let report = env.sync(team_id).await;
    assert!(report.complete);
    assert_eq!(
        titles(&env).await,
        ["Stand-up", "Stand-up (moved)", "Team Day (moved)"]
    );
    assert_eq!(listed(&env).await.len(), 2);
}

#[tokio::test]
async fn a_failed_discovery_never_marks_calendars_gone() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let team = env.dav.add_collection(DavKind::Calendar, "team", "Team");
    env.dav.put_item(&work, "standup.ics", STANDUP_ICS);
    env.dav.put_item(&team, "holiday.ics", HOLIDAY_ICS);
    sync_calendars_now(&env).await;
    let ids = [env.calendar(&work).await, env.calendar(&team).await];
    let unmarked = || async {
        for id in ids {
            assert_eq!(gone_at(&env, id).await.unwrap(), None);
        }
        assert_eq!(listed(&env).await.len(), 2);
    };

    // The home's listing fails: an error, nothing marked.
    env.dav
        .canned("PROPFIND", CALENDAR_HOME, Canned::status(500));
    assert!(env
        .handle
        .discover_dav(env.account.id, DavKind::Calendar)
        .await
        .is_err());
    assert!(matches!(
        sync_calendars_now(&env).await,
        CalendarOutcome::Failed { .. }
    ));
    unmarked().await;
    env.dav.with(|s| s.canned.clear());

    // The sign-in is refused.
    env.dav.with(|s| s.password = "something else".into());
    assert_eq!(
        sync_calendars_now(&env).await,
        CalendarOutcome::SignInRefused
    );
    unmarked().await;
    env.dav.with(|s| s.password = PASSWORD.into());

    // No service found at all.
    env.dav.with(|s| {
        s.well_known = WellKnown::NotFound;
        s.sogo = false;
    });
    assert!(matches!(
        sync_calendars_now(&env).await,
        CalendarOutcome::NoneFound { .. }
    ));
    unmarked().await;
}
