//! Subscribing to a calendar by address and importing a calendar file
//! (calendar-next.html, view 5, decisions 12 to 15), against a local TLS
//! listener for the feed and the DAV fake for the account's calendars: the
//! subscription never reaches the mail server, refreshes keep what they
//! cannot replace, removal keeps everything under Recently Deleted, and an
//! import adds meetings as the person's own events without people.

use super::*;
use crate::calendar::subscribe::{
    FeedProblem, ImportResult, ImportState, Refresh, SubscribeOutcome,
};
use crate::calendar_feed::tests::{dns, fetcher, plain, Reply, Site};

/// Two all-day holidays, the calendar's own name, and a link and an
/// attachment that are never fetched.
const FEED: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Holidays//EN\r\n\
X-WR-CALNAME:Holidays Of The Realm\r\n\
BEGIN:VEVENT\r\n\
UID:andrew-2026@holidays.test\r\n\
DTSTART;VALUE=DATE:20261130\r\n\
SUMMARY:St Andrew's Day\r\n\
URL:https://tracker.test/pixel.png\r\n\
ATTACH:https://tracker.test/file.pdf\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:thanks-2026@holidays.test\r\n\
DTSTART;VALUE=DATE:20261126\r\n\
SUMMARY:Harvest Day\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

/// The same calendar after the site dropped one holiday.
const FEED_ONE: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:andrew-2026@holidays.test\r\n\
DTSTART;VALUE=DATE:20261130\r\n\
SUMMARY:St Andrew's Day\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

async fn site() -> Site {
    Site::start(vec![("/uk.ics", plain(FEED))]).await
}

fn address(site: &Site, host: &str) -> String {
    format!("https://{host}:{}/uk.ics", site.port)
}

async fn subscribed(env: &Env, site: &Site) -> crate::calendar::Calendar {
    match env
        .handle
        .subscribe_calendar(
            env.account.id,
            address(site, "feed.test"),
            None,
            Refresh::Daily,
        )
        .await
        .unwrap()
    {
        SubscribeOutcome::Subscribed(cal) => cal,
        SubscribeOutcome::Refused(p) => panic!("refused: {p:?}"),
    }
}

async fn listed(env: &Env, id: DavCollectionId) -> Option<crate::calendar::Calendar> {
    env.handle
        .calendars()
        .await
        .unwrap()
        .accounts
        .into_iter()
        .flat_map(|a| a.calendars)
        .find(|c| c.id == id)
}

#[tokio::test]
async fn a_subscription_is_read_by_wemailit_and_kept_read_only_off_the_mail_server() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    env.scope.set_feeds(fetcher(&dns(), &site));
    env.dav.clear_log();
    let cal = subscribed(&env, &site).await;
    assert!(cal.read_only);
    assert_eq!(cal.name, "Holidays Of The Realm");
    assert_eq!(cal.events, 2);
    let info = cal.subscription.clone().unwrap();
    assert_eq!(info.host, "feed.test");
    assert_eq!(info.refresh, Refresh::Daily);
    assert!(info.fetched_at.is_some());
    assert_eq!(info.problem, None);
    // Nothing of it reached the mail server.
    assert!(env.dav.log().is_empty(), "{:?}", env.dav.log());
    // One plain GET, with no cookie, sign-in or referrer.
    let heads = site.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    assert!(head.starts_with("get /uk.ics http/1.1"));
    for never in ["cookie", "authorization", "referer"] {
        assert!(!head.contains(never), "{head}");
    }
    // Shown with the account's calendars, never written to.
    assert_eq!(find(&env, "St Andrew's Day").await.len(), 1);
    let err = env
        .handle
        .create_calendar_event(
            cal.id,
            new_fields(),
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .map(drop)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Refused);
    let (id, _) = find(&env, "St Andrew's Day").await[0];
    let deleted = env
        .handle
        .delete_calendar_event(
            id,
            None,
            true,
            "\"any\"".to_owned(),
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await;
    assert!(deleted.is_err(), "{deleted:?}");
    assert_eq!(find(&env, "St Andrew's Day").await.len(), 1);
    // A calendar sync of the account (discovery drops calendars the mail
    // server no longer has) keeps it, and hiding it keeps its events.
    sync_calendars_now(&env).await;
    assert_eq!(listed(&env, cal.id).await.unwrap().events, 2);
    env.handle.set_calendar_shown(cal.id, false).await.unwrap();
    env.handle.set_calendar_shown(cal.id, true).await.unwrap();
    assert_eq!(listed(&env, cal.id).await.unwrap().events, 2);
    // The mail server's DAV routes never see it.
    assert!(env.handle.sync_dav_collection(cal.id).await.is_err());
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_refresh_follows_the_site_and_a_failed_one_keeps_what_was_read() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    env.scope.set_feeds(fetcher(&dns(), &site));
    let cal = subscribed(&env, &site).await;

    // The site dropped a holiday: so does the calendar.
    site.set("/uk.ics", plain(FEED_ONE));
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, None);
    assert_eq!(out.calendar.events, 1);
    assert!(find(&env, "Harvest Day").await.is_empty());

    // Failures change nothing stored, and say since when.
    for (reply, problem) in [
        (
            Reply::Raw("500 Oops", vec![("Content-Length", "0".into())], Vec::new()),
            FeedProblem::Refused,
        ),
        (
            plain(b"<html>not a calendar</html>"),
            FeedProblem::NotCalendar,
        ),
        (
            plain(b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n"),
            FeedProblem::NotCalendar,
        ),
    ] {
        site.set("/uk.ics", reply);
        let out = env
            .handle
            .refresh_calendar_subscription(cal.id)
            .await
            .unwrap();
        assert_eq!(out.problem, Some(problem));
        assert_eq!(out.calendar.events, 1);
        let info = out.calendar.subscription.unwrap();
        assert_eq!(info.problem, Some(problem));
        assert!(info.failing_since.is_some());
        assert_eq!(find(&env, "St Andrew's Day").await.len(), 1);
    }

    // Working again: the failure is forgotten.
    site.set("/uk.ics", plain(FEED));
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, None);
    assert_eq!(out.calendar.events, 2);
    assert_eq!(out.calendar.subscription.unwrap().failing_since, None);

    // Renamed and read weekly.
    let renamed = env
        .handle
        .update_calendar_subscription(cal.id, Some("UK Holidays".into()), Some(Refresh::Weekly))
        .await
        .unwrap();
    assert_eq!(renamed.name, "UK Holidays");
    assert_eq!(renamed.subscription.unwrap().refresh, Refresh::Weekly);
}

#[tokio::test]
async fn addresses_off_the_public_internet_are_refused_and_nothing_is_kept() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    site.set(
        "/to-private",
        Reply::Raw(
            "302 Found",
            vec![
                (
                    "Location",
                    format!("https://private.test:{}/uk.ics", site.port),
                ),
                ("Content-Length", "0".into()),
            ],
            Vec::new(),
        ),
    );
    env.scope.set_feeds(fetcher(&dns(), &site));
    let before = env.handle.calendars().await.unwrap();
    let port = site.port;
    for (text, problem) in [
        (
            format!("http://feed.test:{port}/uk.ics"),
            FeedProblem::NotHttps,
        ),
        (
            "https://192.168.1.20/uk.ics".to_owned(),
            FeedProblem::PrivateAddress,
        ),
        (
            "https://169.254.169.254/latest".to_owned(),
            FeedProblem::PrivateAddress,
        ),
        (
            "https://127.0.0.1/uk.ics".to_owned(),
            FeedProblem::PrivateAddress,
        ),
        (
            format!("https://private.test:{port}/uk.ics"),
            FeedProblem::PrivateAddress,
        ),
        (
            format!("https://feed.test:{port}/to-private"),
            FeedProblem::PrivateAddress,
        ),
        (
            "https://feed.test:8443/uk.ics".to_owned(),
            FeedProblem::NotAllowed,
        ),
        (
            format!("https://ada:pw@feed.test:{port}/uk.ics"),
            FeedProblem::NotAllowed,
        ),
        (
            format!("https://feed.test:{port}/missing.ics"),
            FeedProblem::NotFound,
        ),
    ] {
        let out = env
            .handle
            .subscribe_calendar(env.account.id, text.clone(), None, Refresh::Daily)
            .await
            .unwrap();
        assert_eq!(out, SubscribeOutcome::Refused(problem), "{text}");
    }
    assert_eq!(env.handle.calendars().await.unwrap(), before);
    // webcal:// is read over https.
    let webcal = format!("webcal://feed.test:{port}/uk.ics");
    let out = env
        .handle
        .subscribe_calendar(
            env.account.id,
            webcal,
            Some("Mine".into()),
            Refresh::SixHours,
        )
        .await
        .unwrap();
    let SubscribeOutcome::Subscribed(cal) = out else {
        panic!("{out:?}");
    };
    assert_eq!(cal.name, "Mine");
}

#[tokio::test]
async fn a_removed_subscription_waits_under_recently_deleted_with_its_events() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    env.scope.set_feeds(fetcher(&dns(), &site));
    let cal = subscribed(&env, &site).await;
    env.handle
        .remove_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert!(listed(&env, cal.id).await.is_none());
    assert!(find(&env, "St Andrew's Day").await.is_empty());
    let removed = env.handle.removed_calendar_subscriptions().await.unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].id, cal.id);
    assert_eq!(removed[0].events, 2);
    assert_eq!(removed[0].host, "feed.test");
    // Not refreshed while removed.
    assert!(env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .is_err());
    let back = env
        .handle
        .restore_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(back.events, 2);
    assert_eq!(find(&env, "St Andrew's Day").await.len(), 1);
    assert!(env
        .handle
        .removed_calendar_subscriptions()
        .await
        .unwrap()
        .is_empty());
}

/// A file with the dentist (already in Work), a meeting with people, and a
/// new event.
const FILE: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Elsewhere//EN\r\n\
METHOD:REQUEST\r\n\
BEGIN:VEVENT\r\n\
UID:dentist-1\r\n\
DTSTART:20261127T080000Z\r\n\
SUMMARY:Dentist\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:offsite-9\r\n\
DTSTART:20261118T090000Z\r\n\
DTEND:20261118T170000Z\r\n\
SUMMARY:Team Offsite\r\n\
LOCATION:Harbour House\r\n\
ORGANIZER:mailto:boss@example.org\r\n\
ATTENDEE:mailto:ada@example.org\r\n\
ATTENDEE:mailto:ben@example.org\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:yoga-3\r\n\
DTSTART:20261119T180000Z\r\n\
SUMMARY:Yoga\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

#[tokio::test]
#[allow(clippy::too_many_lines)] // one import from preview to forgotten, in order
async fn an_import_previews_skips_what_is_there_and_adds_meetings_without_people() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("dentist.ics", REMINDED)]).await;
    let preview = env
        .handle
        .read_calendar_file("C:\\Downloads\\team.ics".into(), FILE.to_vec(), c.work)
        .await
        .unwrap();
    assert_eq!(preview.file_name, "team.ics");
    let states: Vec<(&str, ImportState, u32)> = preview
        .events
        .iter()
        .map(|e| (e.uid.as_str(), e.state, e.people))
        .collect();
    assert_eq!(
        states,
        [
            ("dentist-1", ImportState::AlreadyThere, 0),
            ("offsite-9", ImportState::New, 3),
            ("yoga-3", ImportState::New, 0),
        ]
    );
    assert_eq!(preview.events[1].location, "Harbour House");
    // Nothing written by reading.
    assert!(writes(&env).is_empty());
    // Not into a read-only calendar.
    let err = env
        .handle
        .preview_calendar_import(preview.token.clone(), c.team)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Refused);
    // More than one batch is refused.
    assert!(env
        .handle
        .import_calendar_events(preview.token.clone(), c.work, vec!["x".into(); 51])
        .await
        .is_err());

    let added = env
        .handle
        .import_calendar_events(
            preview.token.clone(),
            c.work,
            vec!["offsite-9".into(), "yoga-3".into(), "dentist-1".into()],
        )
        .await
        .unwrap();
    assert_eq!(
        added.results,
        [
            ("offsite-9".to_owned(), ImportResult::Added),
            ("yoga-3".to_owned(), ImportResult::Added),
            ("dentist-1".to_owned(), ImportResult::AlreadyThere),
        ]
    );
    assert_eq!(added.problem, None);
    let puts: Vec<_> = writes(&env)
        .into_iter()
        .filter(|l| l.method == "PUT")
        .collect();
    assert_eq!(puts.len(), 2);
    for put in &puts {
        assert_eq!(put.if_none_match.as_deref(), Some("*"));
        assert!(put.path.starts_with(&c.work_path));
    }
    // The meeting is the person's own now: no organizer, no attendees, no
    // METHOD, the same identity.
    let stored: Vec<String> = env.dav.with(|s| {
        s.collections
            .iter()
            .find(|x| x.path == c.work_path)
            .unwrap()
            .items
            .values()
            .map(|(_, b)| String::from_utf8(b.clone()).unwrap())
            .collect()
    });
    let offsite = stored.iter().find(|b| b.contains("Team Offsite")).unwrap();
    assert!(offsite.contains("UID:offsite-9"));
    for gone in ["ORGANIZER", "ATTENDEE", "METHOD"] {
        assert!(!offsite.contains(gone), "{offsite}");
    }
    assert_eq!(find(&env, "Team Offsite").await.len(), 1);

    // Asked again: everything is there now, nothing is written twice.
    let again = env
        .handle
        .preview_calendar_import(preview.token.clone(), c.work)
        .await
        .unwrap();
    assert!(again
        .events
        .iter()
        .all(|e| e.state == ImportState::AlreadyThere));
    env.dav.clear_log();
    let added = env
        .handle
        .import_calendar_events(preview.token.clone(), c.work, vec!["yoga-3".into()])
        .await
        .unwrap();
    assert_eq!(
        added.results,
        [("yoga-3".to_owned(), ImportResult::AlreadyThere)]
    );
    assert!(writes(&env).is_empty());

    // An imported event deletes as any other: to Recently Deleted.
    let (id, _) = find(&env, "Yoga").await[0];
    let rev = env
        .handle
        .calendar_event_editor(id, None)
        .await
        .unwrap()
        .revision
        .unwrap();
    env.handle
        .delete_calendar_event(
            id,
            None,
            true,
            rev,
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .iter()
        .any(|d| d.summary == "Yoga"));

    // Forgotten: the file is gone.
    env.handle
        .forget_calendar_import(preview.token.clone())
        .await
        .unwrap();
    let err = env
        .handle
        .preview_calendar_import(preview.token.clone(), c.work)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    // Forgotten already: not found, like another person's file.
    let err = env
        .handle
        .forget_calendar_import(preview.token)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn files_that_are_not_calendars_or_too_large_are_refused() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    for raw in [
        b"hello".to_vec(),
        b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".to_vec(),
        vec![b'x'; crate::calendar::file::MAX_FILE_BYTES + 1],
    ] {
        let err = env
            .handle
            .read_calendar_file("a.ics".into(), raw, c.work)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Refused);
    }
}
