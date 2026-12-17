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
use crate::calendar::transfer::{EventTransfer, TransferMode};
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

/// The engine fetches from `site`, and a test may ask for more fetches,
/// faster, than a person may.
fn feeds(env: &Env, site: &Site) {
    env.scope.set_feeds(fetcher(&dns(), site));
    env.scope.set_feed_budget_for_tests(1_000, 0);
}

/// A second person on the same engine, with an account of their own on the
/// same mail host.
async fn other_person(env: &Env) -> OwnerHandle {
    let bea = env.scope.for_owner(OwnerId::new("bea").unwrap());
    let mut config = AccountConfig::mailcow("Bea", USER, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", env.imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 2525, TransportSecurity::None);
    bea.add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    bea
}

/// The name an imported event of `uid` is written under.
fn import_file_name(uid: &str) -> String {
    use std::fmt::Write as _;
    let digest = ring::digest::digest(&ring::digest::SHA256, uid.as_bytes());
    let mut out = String::from("wemailit-import-");
    for b in digest.as_ref().iter().take(16) {
        let _ = write!(out, "{b:02x}");
    }
    out.push_str(".ics");
    out
}

/// The path of `name` in the calendar at `path`.
fn in_calendar(path: &str, name: &str) -> String {
    if path.ends_with('/') {
        format!("{path}{name}")
    } else {
        format!("{path}/{name}")
    }
}

/// A `200` with the body and an `ETag`.
fn versioned(body: &[u8], etag: &str) -> Reply {
    Reply::Raw(
        "200 OK",
        vec![
            ("Content-Length", body.len().to_string()),
            ("ETag", etag.to_owned()),
        ],
        body.to_vec(),
    )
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
    feeds(&env, &site);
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
    feeds(&env, &site);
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
        // An empty calendar is a calendar, but never taken as the site
        // removing every event: what was read is kept (`emptied`).
        (
            plain(b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n"),
            FeedProblem::Emptied,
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
    feeds(&env, &site);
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
        // A name is never said to be private (security review L1).
        (
            format!("https://private.test:{port}/uk.ics"),
            FeedProblem::Unreachable,
        ),
        (
            format!("https://feed.test:{port}/to-private"),
            FeedProblem::Unreachable,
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
    feeds(&env, &site);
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

async fn subscribe_to(env: &Env, address: String) -> crate::calendar::Calendar {
    match env
        .handle
        .subscribe_calendar(env.account.id, address, None, Refresh::Daily)
        .await
        .unwrap()
    {
        SubscribeOutcome::Subscribed(cal) => cal,
        SubscribeOutcome::Refused(p) => panic!("refused: {p:?}"),
    }
}

#[tokio::test]
async fn another_person_cannot_reach_a_subscription_by_its_id() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let shown = subscribed(&env, &site).await;
    let removed = subscribed(&env, &site).await;
    env.handle
        .remove_calendar_subscription(removed.id)
        .await
        .unwrap();
    let bea = other_person(&env).await;
    let asked = site.heads().len();
    for id in [shown.id, removed.id] {
        let refresh = bea.refresh_calendar_subscription(id).await.map(drop);
        let update = bea
            .update_calendar_subscription(id, Some("Mine".into()), Some(Refresh::Weekly))
            .await
            .map(drop);
        let remove = bea.remove_calendar_subscription(id).await;
        let restore = bea.restore_calendar_subscription(id).await.map(drop);
        for (what, result) in [
            ("refresh", refresh),
            ("update", update),
            ("remove", remove),
            ("restore", restore),
        ] {
            assert_eq!(
                result.unwrap_err().code,
                ErrorCode::NotFound,
                "{what} {id:?}"
            );
        }
    }
    assert_eq!(
        bea.removed_calendar_subscriptions().await.unwrap(),
        Vec::new()
    );
    assert_eq!(
        bea.refresh_due_subscriptions().await.unwrap(),
        crate::calendar::subscribe::SubscriptionsRefreshed::default()
    );
    assert_eq!(site.heads().len(), asked, "nothing was fetched for Bea");
    // Ada's are as they were.
    let mine = listed(&env, shown.id).await.unwrap();
    assert_eq!(mine.name, "Holidays Of The Realm");
    assert_eq!(mine.subscription.unwrap().refresh, Refresh::Daily);
    let gone = env.handle.removed_calendar_subscriptions().await.unwrap();
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].id, removed.id);
}

#[tokio::test]
async fn an_empty_calendar_can_be_subscribed_and_never_empties_one_that_had_events() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let empty: &[u8] =
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:On Call\r\nEND:VCALENDAR\r\n";
    let site = Site::start(vec![("/uk.ics", plain(empty))]).await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    assert_eq!(cal.name, "On Call");
    assert_eq!(cal.events, 0);
    assert_eq!(cal.subscription.unwrap().problem, None);
    // Events come: they are read.
    site.set("/uk.ics", plain(FEED));
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!((out.problem, out.calendar.events), (None, 2));
    // The site empties it: what was read stays.
    site.set("/uk.ics", plain(empty));
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Emptied));
    assert_eq!(out.calendar.events, 2);
}

#[tokio::test]
async fn an_unchanged_calendar_is_not_sent_again() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = Site::start(vec![("/uk.ics", versioned(FEED, "\"v1\""))]).await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    site.set(
        "/uk.ics",
        Reply::Raw(
            "304 Not Modified",
            vec![("Content-Length", "0".into())],
            Vec::new(),
        ),
    );
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, None);
    assert_eq!(out.calendar.events, 2);
    assert_eq!(out.calendar.subscription.unwrap().failing_since, None);
    let last = site.heads().last().unwrap().to_ascii_lowercase();
    assert!(last.contains("if-none-match: \"v1\""), "{last}");
}

/// The holidays after the site moved St Andrew's Day (same `UID`).
const FEED_MOVED: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:andrew-2026@holidays.test\r\n\
DTSTART;VALUE=DATE:20261129\r\n\
SUMMARY:St Andrew's Day Observed\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:thanks-2026@holidays.test\r\n\
DTSTART;VALUE=DATE:20261126\r\n\
SUMMARY:Harvest Day\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

#[tokio::test]
async fn a_changed_event_is_replaced_in_place_and_a_removed_one_can_come_back() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    let (andrew, _) = find(&env, "St Andrew's Day").await[0];
    site.set("/uk.ics", plain(FEED_MOVED));
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!((out.problem, out.calendar.events), (None, 2));
    let moved = find(&env, "St Andrew's Day Observed").await;
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].0, andrew, "the same event, changed in place");
    // Removed by the site, then back.
    site.set("/uk.ics", plain(FEED_ONE));
    env.handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert!(find(&env, "Harvest Day").await.is_empty());
    site.set("/uk.ics", plain(FEED));
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.calendar.events, 2);
    assert_eq!(find(&env, "Harvest Day").await.len(), 1);
}

#[tokio::test]
async fn an_event_too_large_to_keep_is_left_out_and_counted() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let mut feed = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:big\r\n\
         DTSTART;VALUE=DATE:20261201\r\nSUMMARY:Big\r\n",
    );
    for n in 0..6 {
        feed.push_str("X-PAD-");
        feed.push_str(&n.to_string());
        feed.push(':');
        feed.push_str(&"x".repeat(200_000));
        feed.push_str("\r\n");
    }
    feed.push_str(
        "END:VEVENT\r\nBEGIN:VEVENT\r\nUID:small\r\nDTSTART;VALUE=DATE:20261202\r\n\
         SUMMARY:Small\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let site = Site::start(vec![("/uk.ics", plain(feed.as_bytes()))]).await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    assert_eq!(cal.events, 1);
    let info = cal.subscription.unwrap();
    assert_eq!(info.left_out, 1);
    assert_eq!(info.problem, None);
}

#[tokio::test]
async fn no_room_for_every_event_is_a_read_that_worked_with_a_note() {
    // Code review F4: what fits is kept, the new version is remembered,
    // and the subscription is read at its own pace, not backed off.
    // The account's Team calendar holds one event (`cals`), and the cap
    // counts every calendar of the account: room for exactly one of the
    // feed's two events.
    let limits = crate::EngineLimits {
        max_dav_items_per_account: 2,
        ..crate::EngineLimits::default()
    };
    let env = env_limits(DavState::default(), limits).await;
    let _ = cals(&env, &[]).await;
    let site = Site::start(vec![("/uk.ics", versioned(FEED, "\"v1\""))]).await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    assert_eq!(cal.events, 1);
    assert_eq!(
        cal.subscription.unwrap().problem,
        Some(FeedProblem::TooLargeToKeep)
    );
    let (due, failures, _) = schedule(&env, cal.id).await;
    assert_eq!(failures, 0);
    assert!((86_400 - SLACK..=86_400).contains(&due), "{due}");
    let stored = env
        .scope
        .subscription_validators_for_tests(cal.id)
        .await
        .unwrap();
    assert_eq!(stored, (Some("\"v1\"".to_owned()), None));
    // Due again: the version was kept, so the site answers "unchanged",
    // and the note still holds.
    env.scope
        .make_subscription_due_for_tests(cal.id)
        .await
        .unwrap();
    let pass = env.handle.refresh_due_subscriptions().await.unwrap();
    assert_eq!((pass.refreshed, pass.failed), (1, 0));
    let last = site.heads().last().unwrap().to_ascii_lowercase();
    assert!(last.contains("if-none-match: \"v1\""), "{last}");
    let (due, failures, _) = schedule(&env, cal.id).await;
    assert_eq!(failures, 0);
    assert!((86_400 - SLACK..=86_400).contains(&due), "{due}");
    let shown = listed(&env, cal.id).await.unwrap();
    assert_eq!(shown.events, 1);
    assert_eq!(
        shown.subscription.unwrap().problem,
        Some(FeedProblem::TooLargeToKeep)
    );
}

#[tokio::test]
async fn fetches_a_person_asks_for_are_limited_before_anything_is_fetched() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    env.scope.set_feeds(fetcher(&dns(), &site));
    env.scope.set_feed_budget_for_tests(3, 60);
    let cal = subscribed(&env, &site).await;
    // Refresh Now right after a fetch: too soon, and the site is not asked
    // (nor is it recorded as a failure).
    let asked = site.heads().len();
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Busy));
    assert_eq!(out.calendar.events, 2);
    assert_eq!(out.calendar.subscription.unwrap().problem, None);
    assert_eq!(site.heads().len(), asked);
    // A refused attempt counts too.
    let refused = env
        .handle
        .subscribe_calendar(
            env.account.id,
            format!("http://feed.test:{}/uk.ics", site.port),
            None,
            Refresh::Daily,
        )
        .await
        .unwrap();
    assert_eq!(refused, SubscribeOutcome::Refused(FeedProblem::NotHttps));
    let _ = subscribed(&env, &site).await;
    // The fourth in ten minutes: busy, and nothing is fetched.
    let asked = site.heads().len();
    let out = env
        .handle
        .subscribe_calendar(
            env.account.id,
            address(&site, "feed.test"),
            None,
            Refresh::Daily,
        )
        .await
        .unwrap();
    assert_eq!(out, SubscribeOutcome::Refused(FeedProblem::Busy));
    assert_eq!(site.heads().len(), asked);
}

#[tokio::test]
async fn one_fetch_per_person_at_a_time() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = Site::start(vec![("/uk.ics", plain(FEED)), ("/slow.ics", Reply::Silent)]).await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    let handle = env.handle.clone();
    let (account, slow) = (
        env.account.id,
        address(&site, "feed.test").replace("uk", "slow"),
    );
    let waiting = tokio::spawn(async move {
        handle
            .subscribe_calendar(account, slow, None, Refresh::Daily)
            .await
    });
    let mut seen = false;
    for _ in 0..200 {
        if site.heads().iter().any(|h| h.contains("/slow.ics")) {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(seen, "the slow site was asked");
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Busy));
    waiting.abort();
}

#[tokio::test]
async fn the_background_pass_refreshes_what_is_due_and_waits_after_a_failure() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    let none = crate::calendar::subscribe::SubscriptionsRefreshed::default();
    // Read just now, daily: not due.
    let asked = site.heads().len();
    assert_eq!(env.handle.refresh_due_subscriptions().await.unwrap(), none);
    assert_eq!(site.heads().len(), asked);
    // Due, and failing: tried once, then not again for six hours.
    env.scope
        .make_subscription_due_for_tests(cal.id)
        .await
        .unwrap();
    site.set(
        "/uk.ics",
        Reply::Raw("500 Oops", vec![("Content-Length", "0".into())], Vec::new()),
    );
    let pass = env.handle.refresh_due_subscriptions().await.unwrap();
    assert_eq!((pass.refreshed, pass.failed), (0, 1));
    assert_eq!(env.handle.refresh_due_subscriptions().await.unwrap(), none);
    assert_eq!(site.heads().len(), asked + 1);
    // Remove then Put Back keeps the wait after the failure (recheck N2).
    for _ in 0..3 {
        env.handle
            .remove_calendar_subscription(cal.id)
            .await
            .unwrap();
        env.handle
            .restore_calendar_subscription(cal.id)
            .await
            .unwrap();
        assert_eq!(env.handle.refresh_due_subscriptions().await.unwrap(), none);
    }
    assert_eq!(site.heads().len(), asked + 1);
    // Due again and working: refreshed.
    env.scope
        .make_subscription_due_for_tests(cal.id)
        .await
        .unwrap();
    site.set("/uk.ics", plain(FEED_ONE));
    let pass = env.handle.refresh_due_subscriptions().await.unwrap();
    assert_eq!((pass.refreshed, pass.failed), (1, 0));
    assert_eq!(listed(&env, cal.id).await.unwrap().events, 1);
    // Read weekly from now on: due a week after its last read.
    env.handle
        .update_calendar_subscription(cal.id, None, Some(Refresh::Weekly))
        .await
        .unwrap();
    assert_eq!(env.handle.refresh_due_subscriptions().await.unwrap(), none);
}

/// `(next due, failures in a row, not before)` of `id`, from now.
async fn schedule(env: &Env, id: DavCollectionId) -> (i64, u32, Option<i64>) {
    env.scope.subscription_schedule_for_tests(id).await.unwrap()
}

/// Slack (seconds) for the clock moving on between recording a schedule and
/// reading it back: the test compares wall-clock seconds, and a loaded
/// machine (builds in parallel, a virus scanner) can pause a test for
/// several seconds (code review F6). A minute is far below every wait
/// checked (5 minutes at least), so it cannot hide a wrong wait.
const SLACK: i64 = 60;

/// Whether `secs` is `base` lengthened by at most the jitter, read back
/// within [`SLACK`].
fn about(secs: i64, base: i64) -> bool {
    use crate::engine::calendar_subscribe::RETRY_JITTER_PERCENT;
    secs >= base - SLACK && secs <= base + base * RETRY_JITTER_PERCENT / 100 + 1
}

#[tokio::test]
async fn a_failing_subscription_backs_off_and_a_clean_read_starts_again() {
    use crate::engine::calendar_subscribe::RETRY_FIRST_SECS;
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    assert_eq!(schedule(&env, cal.id).await.1, 0);
    site.set(
        "/uk.ics",
        Reply::Raw("500 Oops", vec![("Content-Length", "0".into())], Vec::new()),
    );
    // 6 hours, then 12, then 24: each failure in a row doubles the wait.
    for (n, base) in [
        (1, RETRY_FIRST_SECS),
        (2, 2 * RETRY_FIRST_SECS),
        (3, 4 * RETRY_FIRST_SECS),
    ] {
        env.scope
            .make_subscription_due_for_tests(cal.id)
            .await
            .unwrap();
        let pass = env.handle.refresh_due_subscriptions().await.unwrap();
        assert_eq!((pass.refreshed, pass.failed), (0, 1));
        let (due, failures, not_before) = schedule(&env, cal.id).await;
        assert_eq!(failures, n);
        assert!(about(due, base), "failure {n}: due in {due}s");
        assert_eq!(not_before, None);
        // Not due before then: the next pass asks nothing.
        let asked = site.heads().len();
        assert_eq!(
            env.handle.refresh_due_subscriptions().await.unwrap(),
            crate::calendar::subscribe::SubscriptionsRefreshed::default()
        );
        assert_eq!(site.heads().len(), asked);
    }
    // Working again: the back-off starts over, and it is due a day on.
    site.set("/uk.ics", plain(FEED));
    env.scope
        .make_subscription_due_for_tests(cal.id)
        .await
        .unwrap();
    let pass = env.handle.refresh_due_subscriptions().await.unwrap();
    assert_eq!((pass.refreshed, pass.failed), (1, 0));
    let (due, failures, not_before) = schedule(&env, cal.id).await;
    assert_eq!((failures, not_before), (0, None));
    assert!((86_400 - SLACK..=86_400).contains(&due), "{due}");
    // A failure after that waits the first wait again.
    site.set(
        "/uk.ics",
        Reply::Raw("500 Oops", vec![("Content-Length", "0".into())], Vec::new()),
    );
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Refused));
    let (due, failures, _) = schedule(&env, cal.id).await;
    assert_eq!(failures, 1);
    assert!(about(due, RETRY_FIRST_SECS), "{due}");
}

#[tokio::test]
async fn a_site_that_asks_to_wait_is_not_asked_again_before_then() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    // Two days, longer than the first wait after a failure.
    site.set(
        "/uk.ics",
        Reply::Raw(
            "429 Too Many Requests",
            vec![
                ("Retry-After", "172800".into()),
                ("Content-Length", "0".into()),
            ],
            Vec::new(),
        ),
    );
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Refused));
    assert_eq!(out.calendar.events, 2);
    let (due, failures, not_before) = schedule(&env, cal.id).await;
    assert_eq!(failures, 1);
    assert!(due >= 172_800 - SLACK, "{due}");
    assert!(
        not_before.is_some_and(|t| (172_800 - SLACK..=172_800).contains(&t)),
        "{not_before:?}"
    );
    // The site works again, but asked to wait: Refresh Now says what it
    // said last and asks nothing; nor does the background pass.
    site.set("/uk.ics", plain(FEED));
    let asked = site.heads().len();
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Refused));
    assert_eq!(
        env.handle.refresh_due_subscriptions().await.unwrap(),
        crate::calendar::subscribe::SubscriptionsRefreshed::default()
    );
    assert_eq!(site.heads().len(), asked);
    assert_eq!(schedule(&env, cal.id).await.1, 1, "nothing more recorded");
}

#[tokio::test]
async fn a_site_that_asks_to_wait_without_saying_how_long_is_not_asked_again_at_once() {
    // Security review F3: Refresh Now cannot ask it again and again.
    use crate::calendar_feed::SITE_HOLD_DEFAULT;
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    site.set(
        "/uk.ics",
        Reply::Raw(
            "503 Service Unavailable",
            vec![("Content-Length", "0".into())],
            Vec::new(),
        ),
    );
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Refused));
    let hold = i64::try_from(SITE_HOLD_DEFAULT.as_secs()).unwrap();
    let (_, failures, not_before) = schedule(&env, cal.id).await;
    assert_eq!(failures, 1);
    assert!(
        not_before.is_some_and(|t| (hold - SLACK..=hold).contains(&t)),
        "{not_before:?}"
    );
    site.set("/uk.ics", plain(FEED));
    let asked = site.heads().len();
    for _ in 0..3 {
        let out = env
            .handle
            .refresh_calendar_subscription(cal.id)
            .await
            .unwrap();
        assert_eq!(out.problem, Some(FeedProblem::Refused));
    }
    assert_eq!(site.heads().len(), asked);
}

#[tokio::test]
async fn a_calendar_far_in_the_future_is_read_and_never_stops_the_reader() {
    // Security review F2: a year near 9999 in a calendar with its own zone.
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-TIMEZONE:Europe/Berlin\r\n\
                BEGIN:VEVENT\r\nUID:far@office.test\r\nDTSTART:99990101T090000\r\n\
                SUMMARY:Far\r\nEND:VEVENT\r\n\
                BEGIN:VEVENT\r\nUID:near@office.test\r\nDTSTART:20261201T090000\r\n\
                SUMMARY:Near\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let site = Site::start(vec![("/uk.ics", plain(feed.as_bytes()))]).await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    assert_eq!(cal.events, 2);
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, None);
    assert_eq!(schedule(&env, cal.id).await.1, 0);
}

#[tokio::test]
async fn a_site_over_its_budget_is_not_asked_and_waits_a_few_minutes_without_failing() {
    use crate::engine::calendar_subscribe::{SITE_BUSY_WAIT_MIN_SECS, SITE_BUSY_WAIT_SECS};
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    env.scope.set_feeds(fetcher(&dns(), &site).with_site_limits(
        crate::calendar_feed::SiteLimits {
            host_per_window: 1,
            ..crate::calendar_feed::SiteLimits::default()
        },
    ));
    env.scope.set_feed_budget_for_tests(1_000, 0);
    let cal = subscribed(&env, &site).await;
    let asked = site.heads().len();
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::Busy));
    assert_eq!(out.calendar.subscription.unwrap().problem, None);
    // Not a failure, and never due later than it was (a day on).
    let (due, failures, _) = schedule(&env, cal.id).await;
    assert_eq!(failures, 0);
    assert!(due > 86_400 - SLACK, "{due}");
    // The background pass moves it a few minutes on (code review F1), and
    // nothing failed.
    env.scope
        .make_subscription_due_for_tests(cal.id)
        .await
        .unwrap();
    assert_eq!(
        env.handle.refresh_due_subscriptions().await.unwrap(),
        crate::calendar::subscribe::SubscriptionsRefreshed::default()
    );
    let (due, failures, _) = schedule(&env, cal.id).await;
    assert!(
        (SITE_BUSY_WAIT_MIN_SECS - SLACK..=SITE_BUSY_WAIT_SECS).contains(&due),
        "due in {due}s"
    );
    assert_eq!(failures, 0);
    assert_eq!(site.heads().len(), asked);
}

#[tokio::test]
async fn a_subscription_postponed_for_several_refreshes_shows_busy_without_failing() {
    // Recheck N4: postponed quietly at first, but once its last good read
    // is more than three refresh periods old, the busy status shows.
    use crate::engine::calendar_subscribe::POSTPONED_SILENT_PERIODS;
    async fn pass(env: &Env, id: DavCollectionId) -> u32 {
        env.scope.make_subscription_due_for_tests(id).await.unwrap();
        env.handle.refresh_due_subscriptions().await.unwrap().failed
    }
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    env.scope.set_feeds(fetcher(&dns(), &site).with_site_limits(
        crate::calendar_feed::SiteLimits {
            host_per_window: 1,
            ..crate::calendar_feed::SiteLimits::default()
        },
    ));
    env.scope.set_feed_budget_for_tests(1_000, 0);
    let cal = subscribed(&env, &site).await;
    let asked = site.heads().len();
    // Read today: postponed without a word.
    assert_eq!(pass(&env, cal.id).await, 0);
    let problem = listed(&env, cal.id)
        .await
        .unwrap()
        .subscription
        .unwrap()
        .problem;
    assert_eq!(problem, None);
    // Just within three days: still quiet.
    let day = Refresh::Daily.seconds();
    env.scope
        .age_subscription_read_for_tests(cal.id, POSTPONED_SILENT_PERIODS * day - 3_600)
        .await
        .unwrap();
    assert_eq!(pass(&env, cal.id).await, 0);
    let problem = listed(&env, cal.id)
        .await
        .unwrap()
        .subscription
        .unwrap()
        .problem;
    assert_eq!(problem, None);
    // Past three days: the busy status shows, and it is not a failure.
    env.scope
        .age_subscription_read_for_tests(cal.id, 7_200)
        .await
        .unwrap();
    assert_eq!(pass(&env, cal.id).await, 0);
    let shown = listed(&env, cal.id).await.unwrap();
    assert_eq!(shown.events, 2);
    assert_eq!(shown.subscription.unwrap().problem, Some(FeedProblem::Busy));
    assert_eq!(schedule(&env, cal.id).await.1, 0);
    // The site was never asked meanwhile.
    assert_eq!(site.heads().len(), asked);
}

#[tokio::test]
async fn a_busy_site_never_keeps_the_pass_from_the_persons_other_sites() {
    // Code review F1: five subscriptions on a site over its budget, one on
    // another site; the pass reads four at a time.
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    env.scope.set_feeds(fetcher(&dns(), &site).with_site_limits(
        crate::calendar_feed::SiteLimits {
            host_per_window: 5,
            ..crate::calendar_feed::SiteLimits::default()
        },
    ));
    env.scope.set_feed_budget_for_tests(1_000, 0);
    let mut busy = Vec::new();
    for n in 0..5 {
        let path = format!("/busy-{n}.ics");
        site.set(&path, plain(FEED));
        let at = format!("https://feed.test:{}{path}", site.port);
        busy.push(subscribe_to(&env, at).await.id);
    }
    let other = subscribe_to(&env, address(&site, "other.test")).await.id;
    for id in busy.iter().chain([&other]) {
        env.scope
            .make_subscription_due_for_tests(*id)
            .await
            .unwrap();
    }
    let asked = site.heads().len();
    let first = env.handle.refresh_due_subscriptions().await.unwrap();
    let second = env.handle.refresh_due_subscriptions().await.unwrap();
    assert_eq!(
        (
            first.refreshed + second.refreshed,
            first.failed + second.failed
        ),
        (1, 0),
        "{first:?} {second:?}"
    );
    // Only the other site was asked.
    let heads = site.heads();
    assert_eq!(heads.len(), asked + 1);
    assert!(heads.last().unwrap().contains("GET /uk.ics"), "{heads:?}");
    for id in busy {
        let (due, failures, _) = schedule(&env, id).await;
        assert_eq!(failures, 0);
        assert!(due > 0, "{due}");
    }
}

#[tokio::test]
async fn times_without_a_zone_are_in_the_calendars_own_zone() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Office\r\n\
                X-WR-TIMEZONE:America/New_York\r\n\
                BEGIN:VEVENT\r\nUID:standup@office.test\r\n\
                DTSTART:20261201T090000\r\nDTEND:20261201T093000\r\n\
                SUMMARY:Standup\r\nEND:VEVENT\r\n\
                BEGIN:VEVENT\r\nUID:party@office.test\r\n\
                DTSTART;VALUE=DATE:20261218\r\nSUMMARY:Party\r\nEND:VEVENT\r\n\
                END:VCALENDAR\r\n";
    let site = Site::start(vec![("/uk.ics", plain(feed.as_bytes()))]).await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    assert_eq!(cal.events, 2);
    let day = |d: i8, h: i8| {
        jiff::civil::date(2026, 12, d)
            .at(h, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_second()
    };
    let range = env
        .handle
        .calendar_events(EventQuery {
            from: day(1, 0),
            to: day(20, 0),
            time_zone: "Europe/Berlin".into(),
            show_declined: false,
        })
        .await
        .unwrap();
    let standup = range
        .occurrences
        .iter()
        .find(|o| o.summary == "Standup")
        .unwrap();
    // 09:00 in New York in December is 14:00 UTC, wherever it is viewed.
    assert_eq!(standup.start, day(1, 14));
    assert_eq!(standup.time_zone.as_deref(), Some("America/New_York"));
    // An all-day event stays a day.
    let party = range
        .occurrences
        .iter()
        .find(|o| o.summary == "Party")
        .unwrap();
    assert!(party.all_day);
    assert_eq!(party.start_date.as_deref(), Some("2026-12-18"));
}

#[tokio::test]
async fn a_removed_subscription_is_forgotten_by_its_owners_pass_after_thirty_days() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    env.handle
        .remove_calendar_subscription(cal.id)
        .await
        .unwrap();
    env.scope
        .age_removed_subscription_for_tests(cal.id, 29)
        .await
        .unwrap();
    env.handle.refresh_due_subscriptions().await.unwrap();
    assert_eq!(
        env.handle
            .removed_calendar_subscriptions()
            .await
            .unwrap()
            .len(),
        1
    );
    env.scope
        .age_removed_subscription_for_tests(cal.id, 31)
        .await
        .unwrap();
    // Reading the list changes nothing (it no longer shows it).
    assert_eq!(
        env.handle.removed_calendar_subscriptions().await.unwrap(),
        Vec::new()
    );
    assert!(env
        .scope
        .stored_subscription_address_for_tests(cal.id)
        .await
        .is_ok());
    // Another person's pass leaves it alone; its owner's forgets it.
    other_person(&env)
        .await
        .refresh_due_subscriptions()
        .await
        .unwrap();
    assert!(env
        .scope
        .stored_subscription_address_for_tests(cal.id)
        .await
        .is_ok());
    env.handle.refresh_due_subscriptions().await.unwrap();
    assert!(env
        .scope
        .stored_subscription_address_for_tests(cal.id)
        .await
        .is_err());
}

#[tokio::test]
async fn the_address_is_stored_sealed_and_a_lost_key_says_so() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = Site::start(vec![("/private/abc123secret/uk.ics", plain(FEED))]).await;
    feeds(&env, &site);
    let cal = subscribe_to(
        &env,
        format!(
            "https://feed.test:{}/private/abc123secret/uk.ics",
            site.port
        ),
    )
    .await;
    let stored = env
        .scope
        .stored_subscription_address_for_tests(cal.id)
        .await
        .unwrap();
    assert!(!stored.contains("abc123secret"), "{stored}");
    assert!(!stored.contains("feed.test"), "{stored}");
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, None);
    // The key goes (as when a blocked person's passwords are removed): the
    // address cannot be read again, and the events stay.
    env.scope
        .secrets_for_tests()
        .delete(&crate::secret::SecretKey::new(
            OwnerId::local(),
            env.account.id,
            crate::secret::SecretKind::CalendarFeedKey,
        ))
        .unwrap();
    let out = env
        .handle
        .refresh_calendar_subscription(cal.id)
        .await
        .unwrap();
    assert_eq!(out.problem, Some(FeedProblem::AddressLost));
    assert_eq!(out.calendar.events, 2);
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

/// The events of `uid` stored on the mail server in the calendar at `path`.
fn on_server(env: &Env, path: &str, uid: &str) -> usize {
    let line = format!("UID:{uid}\r\n");
    env.dav.with(|s| {
        s.collections
            .iter()
            .find(|x| x.path == path)
            .unwrap()
            .items
            .values()
            .filter(|(_, b)| String::from_utf8_lossy(b).contains(&line))
            .count()
    })
}

#[tokio::test]
async fn an_import_stops_at_a_failure_and_a_retry_finds_what_was_added() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let preview = env
        .handle
        .read_calendar_file("team.ics".into(), FILE.to_vec(), c.work)
        .await
        .unwrap();
    // The mail server adds Yoga but its answer is lost.
    let yoga = in_calendar(&c.work_path, &import_file_name("yoga-3"));
    env.dav
        .with(|s| s.lose_answer.push(("PUT".into(), yoga.clone())));
    let first = env
        .handle
        .import_calendar_events(
            preview.token.clone(),
            c.work,
            vec!["yoga-3".into(), "offsite-9".into()],
        )
        .await
        .unwrap();
    assert_eq!(
        first.results,
        [
            ("yoga-3".to_owned(), ImportResult::Failed),
            ("offsite-9".to_owned(), ImportResult::NotTried),
        ]
    );
    assert!(first.problem.is_some());
    assert_eq!(on_server(&env, &c.work_path, "offsite-9"), 0, "not tried");
    // Try Again: Yoga is found at its own address, never added twice.
    let again = env
        .handle
        .import_calendar_events(
            preview.token.clone(),
            c.work,
            vec!["yoga-3".into(), "offsite-9".into()],
        )
        .await
        .unwrap();
    assert_eq!(
        again.results,
        [
            ("yoga-3".to_owned(), ImportResult::AlreadyThere),
            ("offsite-9".to_owned(), ImportResult::Added),
        ]
    );
    assert_eq!(again.problem, None);
    assert_eq!(on_server(&env, &c.work_path, "yoga-3"), 1);
    // A second file with the same events, read before anything was synced
    // back: the same addresses, so nothing is added twice either.
    let other = env
        .handle
        .read_calendar_file("again.ics".into(), FILE.to_vec(), c.work)
        .await
        .unwrap();
    let third = env
        .handle
        .import_calendar_events(other.token, c.work, vec!["yoga-3".into()])
        .await
        .unwrap();
    assert_eq!(
        third.results,
        [("yoga-3".to_owned(), ImportResult::AlreadyThere)]
    );
    assert_eq!(on_server(&env, &c.work_path, "yoga-3"), 1);
}

/// Events whose people hide behind a folded name, a grouped name or inside
/// another component (security recheck N1), each `UID:hide-<n>`.
const HIDDEN: [&[u8]; 3] = [
    b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:hide-1\r\n\
      DTSTART:20261119T120000Z\r\nSUMMARY:Hidden One\r\n\
      X.ORGANIZER:mailto:boss@example.org\r\nX.ATTENDEE:mailto:victim@example.org\r\n\
      END:VEVENT\r\nEND:VCALENDAR\r\n",
    b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Z\r\n\
      BEGIN:VEVENT\r\nUID:inner\r\nORGA\r\n NIZER:mailto:boss@example.org\r\n\
      ATTE\r\n NDEE:mailto:victim@example.org\r\nEND:VEVENT\r\nEND:VTIMEZONE\r\n\
      BEGIN:VEVENT\r\nUID:hide-2\r\nDTSTART;TZID=Z:20261119T120000\r\n\
      SUMMARY:Hidden Two\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:hide-3\r\n\
      DTSTART:20261119T120000Z\r\nSUMMARY:Hidden Three\r\nBEGIN:VEV\r\n ENT\r\n\
      UID:inner\r\nATTE\r\n NDEE:mailto:victim@example.org\r\nEND:VEVENT\r\n\
      END:VEVENT\r\nEND:VCALENDAR\r\n",
];

#[tokio::test]
async fn people_hidden_by_folding_grouping_or_nesting_are_never_imported() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    for (i, file) in HIDDEN.iter().enumerate() {
        let uid = format!("hide-{}", i + 1);
        let preview = env
            .handle
            .read_calendar_file("hidden.ics".into(), file.to_vec(), c.work)
            .await
            .unwrap();
        let added = env
            .handle
            .import_calendar_events(preview.token, c.work, vec![uid.clone()])
            .await
            .unwrap();
        assert_eq!(added.results, [(uid.clone(), ImportResult::Unreadable)]);
        assert_eq!(on_server(&env, &c.work_path, &uid), 0);
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn copy_to_from_a_subscription_never_sends_hidden_people() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let mut feed = FEED[..FEED.len() - b"END:VCALENDAR\r\n".len()].to_vec();
    for file in HIDDEN {
        // The events (and zones) of each file, inside the one calendar.
        let inner = file
            .strip_prefix(b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\n".as_slice())
            .and_then(|f| f.strip_suffix(b"END:VCALENDAR\r\n".as_slice()))
            .unwrap();
        feed.extend_from_slice(inner);
    }
    feed.extend_from_slice(b"END:VCALENDAR\r\n");
    let site = Site::start(vec![("/uk.ics", plain(&feed))]).await;
    feeds(&env, &site);
    let _sub = subscribed(&env, &site).await;
    for summary in ["Hidden One", "Hidden Two", "Hidden Three"] {
        let (id, _) = find(&env, summary).await[0];
        let err = env
            .handle
            .transfer_calendar_event(id, c.work, TransferMode::Copy, None)
            .await
            .unwrap_err();
        assert!(
            err.code == ErrorCode::Refused && err.message.contains("invitations"),
            "{summary}: {err:?}"
        );
    }
    assert!(writes(&env).is_empty());
    // A plain event of the same calendar copies.
    let (id, _) = find(&env, "St Andrew's Day").await[0];
    let copied = env
        .handle
        .transfer_calendar_event(id, c.work, TransferMode::Copy, None)
        .await
        .unwrap();
    assert!(matches!(copied, EventTransfer::Copied { .. }), "{copied:?}");
}

#[tokio::test]
async fn people_hidden_behind_a_lone_carriage_return_are_never_sent_anything() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let file = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:lunch-1\r\n\
                 DTSTART:20261119T120000Z\r\n\
                 SUMMARY:Lunch\rATTENDEE;RSVP=TRUE:mailto:victim@example.org\r\n\
                 DESCRIPTION:Bring\rORGANIZER:mailto:boss@example.org\r\n\
                 END:VEVENT\r\nEND:VCALENDAR\r\n";
    let preview = env
        .handle
        .read_calendar_file("lunch.ics".into(), file.to_vec(), c.work)
        .await
        .unwrap();
    // WeMailIt reads the people a calendar server would read.
    assert_eq!(preview.events[0].people, 2);
    let added = env
        .handle
        .import_calendar_events(preview.token, c.work, vec!["lunch-1".into()])
        .await
        .unwrap();
    assert_eq!(added.results, [("lunch-1".to_owned(), ImportResult::Added)]);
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
    let lunch = stored.iter().find(|b| b.contains("UID:lunch-1")).unwrap();
    for gone in ["ATTENDEE", "ORGANIZER", "victim@", "boss@"] {
        assert!(!lunch.contains(gone), "{lunch}");
    }
    assert!(!lunch.replace("\r\n", "").contains(['\r', '\n']));
}

#[tokio::test]
async fn a_subscribed_calendar_is_never_exported() {
    let env = env(DavState::default()).await;
    let _ = cals(&env, &[]).await;
    let site = site().await;
    feeds(&env, &site);
    let cal = subscribed(&env, &site).await;
    let err = env.handle.export_calendar(cal.id, None).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Refused);
    // Another person is not told it exists.
    let bea = other_person(&env).await;
    let err = bea.export_calendar(cal.id, None).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}
