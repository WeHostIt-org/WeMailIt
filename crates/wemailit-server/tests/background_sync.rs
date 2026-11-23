//! Background mail sync on the server (`wemailit_server::background`), against
//! the engine's fake IMAP server over TLS (see `common/mailfake.rs`).
//!
//! Where a test needs syncs to keep coming, the scheduler runs with a
//! one-second interval and every wait polls up to a deadline of whole
//! seconds, so a slow machine only makes the tests slower. Where a test looks
//! at one background sync (joining it, making it give way), the interval is an
//! hour and the first sync starts at once, so exactly one runs, and every step
//! waits for something it can observe (a held IMAP command, a joined Sync)
//! rather than for a fixed time. The recent-activity rule uses the server's
//! manual clock.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD};
use common::{Client, TestServer, USER_PASSWORD};
use wemailit_core::background::{Attempt, BackgroundHost, BackgroundSync, BackgroundSyncConfig};
use wemailit_server::background::{
    BackgroundOptions, Key, ServerHost, ACTIVE_WINDOW_SECONDS, AUTH_RECHECK,
};

/// How long a test waits for something background sync should do.
const DEADLINE: Duration = Duration::from_secs(60);

/// Background sync every second, every account due at once.
fn fast() -> BackgroundOptions {
    let mut schedule = BackgroundSyncConfig::every(Duration::from_secs(1));
    schedule.first_spread = Duration::ZERO;
    schedule.busy_retry = Duration::from_secs(1);
    schedule.refresh = Duration::from_secs(1);
    schedule.max_parallel = 4;
    BackgroundOptions {
        schedule,
        active_window: ACTIVE_WINDOW_SECONDS,
        auth_recheck: AUTH_RECHECK,
    }
}

/// One background sync of each account at once, then none for an hour (also
/// after a busy or failed one).
fn once() -> BackgroundOptions {
    let hour = Duration::from_hours(1);
    let mut schedule = BackgroundSyncConfig::every(hour);
    schedule.first_spread = Duration::ZERO;
    schedule.busy_retry = hour;
    schedule.max_parallel = 4;
    BackgroundOptions {
        schedule,
        active_window: ACTIVE_WINDOW_SECONDS,
        auth_recheck: AUTH_RECHECK,
    }
}

/// Polls `done` until it holds, failing after [`DEADLINE`].
async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !done() {
        assert!(started.elapsed() < DEADLINE, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn public_id(s: &TestServer, email: &str) -> String {
    let email = email.to_owned();
    s.state
        .db()
        .call(move |c| {
            Ok(c.query_row(
                "SELECT public_id FROM users WHERE email = ?1",
                [email],
                |r| r.get::<_, String>(0),
            )?)
        })
        .await
        .unwrap()
}

/// The subjects in the person's first account's INBOX (no sync is asked for).
async fn inbox_subjects(c: &mut Client<'_>) -> Vec<String> {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let Some(account) = accounts[0]["id"].as_str() else {
        return Vec::new();
    };
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let Some(inbox) = folders
        .as_array()
        .and_then(|f| f.iter().find(|f| f["role"] == "inbox"))
        .and_then(|f| f["id"].as_str())
    else {
        return Vec::new();
    };
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    page["items"].as_array().map_or_else(Vec::new, |items| {
        items
            .iter()
            .filter_map(|i| i["subject"].as_str().map(str::to_owned))
            .collect()
    })
}

/// Waits until `subject` is in the INBOX, without pressing Sync.
async fn wait_for_subject(c: &mut Client<'_>, subject: &str) {
    let started = std::time::Instant::now();
    loop {
        if inbox_subjects(c).await.iter().any(|s| s == subject) {
            return;
        }
        assert!(
            started.elapsed() < DEADLINE,
            "{subject:?} did not arrive by itself"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn count(s: &TestServer, sql: &'static str) -> i64 {
    s.state
        .db()
        .call(move |c| Ok(c.query_row(sql, [], |r| r.get::<_, i64>(0))?))
        .await
        .unwrap()
}

async fn stored_passwords(s: &TestServer) -> i64 {
    count(s, "SELECT COUNT(*) FROM mail_secrets").await
}

async fn sync_account(c: &mut Client<'_>) -> common::Res {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    c.send(
        Method::POST,
        &format!("/api/v1/mail/accounts/{id}/sync"),
        None,
        &[],
    )
    .await
}

async fn sync_inbox(c: &mut Client<'_>) -> common::Res {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders
        .as_array()
        .and_then(|f| f.iter().find(|f| f["role"] == "inbox"))
        .and_then(|f| f["id"].as_str())
        .unwrap()
        .to_owned();
    c.send(
        Method::POST,
        &format!("/api/v1/mail/folders/{inbox}/sync"),
        None,
        &[],
    )
    .await
}

/// New mail arrives without Sync; a Sync of the account pressed while a
/// background sync of it runs joins it, a Sync of a folder makes it give way
/// (neither is refused); stopping ends it all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_mail_arrives_without_pressing_sync_and_sync_still_works() {
    let (fake, s) = mailfake::start().await;
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let ada = public_id(&s, ADA).await;
    let background = s.state.start_background_sync(&fast()).unwrap();
    // A second start while it runs is refused.
    assert!(s.state.start_background_sync(&fast()).is_err());

    // The first sync, and then a new message, come by themselves.
    wait_for_subject(&mut c, "Quarterly Numbers").await;
    fake.add_message("INBOX", "<second@example.org>", "Fresh News", "Just in.");
    wait_for_subject(&mut c, "Fresh News").await;
    tokio::time::timeout(DEADLINE, background.stop())
        .await
        .expect("background sync stops");

    // Sync of the account pressed while a background sync of it runs: it
    // joins the background sync, waits for it and answers with its result,
    // without a sync of its own.
    let (reached, release) = fake.hold("LIST");
    let background = s.state.start_background_sync(&once()).unwrap();
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("a background sync started");
    fake.add_message("INBOX", "<joined@example.org>", "Joined News", "Held.");
    let logins = fake.logins();
    let (r, ()) = tokio::join!(sync_account(&mut c), async {
        wait_until("the Sync joined", || {
            s.state.joined_background_syncs(&ada) == 1
        })
        .await;
        release.notify_one();
    });
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "completed");
    assert_eq!(fake.logins(), logins, "the Sync ran no sync of its own");
    assert!(inbox_subjects(&mut c)
        .await
        .contains(&"Joined News".to_owned()));
    background.stop().await;

    // Sync of a folder pressed while a background sync runs: the background
    // sync gives way and the Sync runs (it is not told a sync is running).
    let (reached, release) = fake.hold("LIST");
    let background = s.state.start_background_sync(&once()).unwrap();
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("a background sync started");
    fake.add_message("INBOX", "<folder@example.org>", "Folder News", "Pressed.");
    let r = sync_inbox(&mut c).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "completed");
    assert!(inbox_subjects(&mut c)
        .await
        .contains(&"Folder News".to_owned()));
    assert!(!s.state.sync_running_for(&ada));
    release.notify_one();

    // Stopped with the server: nothing syncs afterwards.
    tokio::time::timeout(DEADLINE, background.stop())
        .await
        .expect("background sync stops");
    let logins = fake.logins();
    fake.add_message("INBOX", "<third@example.org>", "Too Late", "After stop.");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(fake.logins(), logins, "no sync after stop");
    assert!(!inbox_subjects(&mut c)
        .await
        .contains(&"Too Late".to_owned()));
}

/// Refusals background sync recorded in the audit log (repeats merged), all
/// marked as background sync's: no actor id, no client address.
async fn refusals(s: &TestServer) -> i64 {
    count(
        s,
        "SELECT COALESCE(SUM(json_extract(details, '$.count')), 0) FROM audit_log \
         WHERE action = 'mail.background_password_refused' AND actor = 'background-sync' \
         AND actor_user_id IS NULL AND client_ip IS NULL",
    )
    .await
}

/// Waits until background sync records a refusal after `before`, then checks
/// it is parked: Carl's old password is not offered again for 4 seconds, and
/// the stored password is still there.
async fn wait_until_parked(s: &TestServer, fake: &wemailit_core::testing::FakeImap, before: i64) {
    let started = std::time::Instant::now();
    while refusals(s).await == before {
        assert!(started.elapsed() < DEADLINE, "the refusal was not recorded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let offered = || {
        fake.passwords_offered()
            .iter()
            .filter(|p| *p == "Carl-Mailbox-Old-1")
            .count()
    };
    let tries = offered();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(offered(), tries, "a refused password was tried again");
    assert_eq!(stored_passwords(s).await, 1);
}

/// A refused sign-in in the background deletes nothing and ends no session:
/// the account is parked (not tried again) and the audit log says so. A
/// Sync the person presses that works brings it back; a Sync pressed while
/// the password is refused handles it as always (deleted, Mailbox Login
/// sessions ended), and a Mailbox Login with the new password resumes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_password_parks_background_sync_and_deletes_nothing() {
    let (fake, s) = mailfake::start().await;
    // Carl has a WeMailIt password too: his local session stays active after
    // a refusal ends his Mailbox Login session.
    s.add_user("carl@example.com", USER_PASSWORD).await;
    fake.add_user("carl@example.com", "Carl-Mailbox-Old-1");
    let mut mailbox = s.client();
    assert_eq!(
        mailbox
            .login_mailbox("carl@example.com", "Carl-Mailbox-Old-1")
            .await
            .status,
        StatusCode::OK
    );
    let mut local = s.client();
    assert_eq!(
        local.login("carl@example.com", USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let background = s.state.start_background_sync(&fast()).unwrap();
    wait_for_subject(&mut local, "Quarterly Numbers").await;
    assert_eq!(stored_passwords(&s).await, 1);
    // The mail server refuses every login for a while (a plain NO): nothing
    // is deleted, no session ends, and it is not tried again.
    fake.set_login_reply(Some("NO Logins are refused right now"));
    wait_until_parked(&s, &fake, 0).await;
    assert_eq!(
        mailbox.get("/api/v1/auth/session").await.status,
        StatusCode::OK
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'mail.password_rejected'"
        )
        .await,
        0
    );
    // The fault ends; a Sync Carl presses works and brings background sync back.
    fake.set_login_reply(None);
    let r = sync_account(&mut local).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    fake.add_message("INBOX", "<back@example.org>", "Back Again", "Hello.");
    wait_for_subject(&mut local, "Back Again").await;

    // The mailbox password changes on the mail server: parked again, kept.
    let before = refusals(&s).await;
    fake.add_user("carl@example.com", "Carl-Mailbox-New-2");
    wait_until_parked(&s, &fake, before).await;
    // A Sync pressed now handles it as always: deleted, the Mailbox Login
    // session ended, the local one kept.
    let r = sync_account(&mut local).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "mail_authentication_failed"
        ),
        "{}",
        r.body
    );
    assert_eq!(stored_passwords(&s).await, 0);
    assert_eq!(
        mailbox.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        local.get("/api/v1/auth/session").await.status,
        StatusCode::OK
    );

    // A Mailbox Login with the new password stores it: background sync resumes.
    let mut again = s.client();
    assert_eq!(
        again
            .login_mailbox("carl@example.com", "Carl-Mailbox-New-2")
            .await
            .status,
        StatusCode::OK
    );
    fake.add_message("INBOX", "<after@example.org>", "Back Once More", "Hi.");
    wait_for_subject(&mut local, "Back Once More").await;
    background.stop().await;
}

/// Signing out ends the person's running background sync at once; a session
/// ended otherwise (here: deleted, as a revocation does) ends it at the next
/// check while it runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_sync_ends_when_its_authorization_ends() {
    let (fake, s) = mailfake::start().await;
    for how in ["sign-out", "revocation"] {
        let mut c = s.client();
        assert_eq!(
            c.login_mailbox(ADA, ADA_PASSWORD).await.status,
            StatusCode::OK
        );
        let ada = public_id(&s, ADA).await;
        let (reached, release) = fake.hold("LIST");
        let mut options = once();
        options.auth_recheck = Duration::from_millis(100);
        let background = s.state.start_background_sync(&options).unwrap();
        tokio::time::timeout(DEADLINE, reached.notified())
            .await
            .expect("a background sync started");
        assert!(s.state.sync_running_for(&ada));
        if how == "sign-out" {
            let r = c.post("/api/v1/auth/logout", &serde_json::json!({})).await;
            assert!(r.status.is_success(), "{}", r.body);
        } else {
            let ended = s
                .state
                .db()
                .call(|c| Ok(c.execute("DELETE FROM sessions WHERE method = 'mailbox_login'", [])?))
                .await
                .unwrap();
            assert_eq!(ended, 1);
        }
        wait_until(how, || !s.state.sync_running_for(&ada)).await;
        release.notify_one();
        background.stop().await;
    }
}

/// Only people whose session was seen in the last 30 minutes take part, and
/// only their accounts with a stored password (an account without one is
/// listed as not ready, and a sync of it is skipped without a login); a
/// request brings them back.
#[tokio::test]
async fn only_recently_active_people_take_part() {
    let (fake, s) = mailfake::start().await;
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    // The administrator is signed in (setup) but has no mail account.
    assert_eq!(host.candidates().await.unwrap().len(), 0);

    let mut c = s.client();
    assert_eq!(
        c.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let list = host.candidates().await.unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    assert!(list[0].ready, "a stored password");
    let key: Key = list[0].key;

    // Without its stored password: listed, not ready, skipped without a login.
    assert_eq!(stored_passwords(&s).await, 1);
    s.state
        .db()
        .call(|c| {
            c.execute("CREATE TABLE kept AS SELECT * FROM mail_secrets", [])?;
            c.execute("DELETE FROM mail_secrets", [])?;
            Ok(())
        })
        .await
        .unwrap();
    let list = host.candidates().await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(!list[0].ready, "no stored password");
    let logins = fake.logins();
    let offered = fake.passwords_offered().len();
    assert_eq!(host.sync(key).await, Attempt::Skipped);
    assert_eq!(fake.logins(), logins);
    assert_eq!(
        fake.passwords_offered().len(),
        offered,
        "no login was tried"
    );
    s.state
        .db()
        .call(|c| {
            c.execute("INSERT INTO mail_secrets SELECT * FROM kept", [])?;
            c.execute("DROP TABLE kept", [])?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(host.candidates().await.unwrap()[0].ready);

    // 29 minutes later: still active.
    s.clock.advance(29 * 60);
    assert_eq!(host.candidates().await.unwrap().len(), 1);
    // 31 minutes without a request: the session lives on (12 hours idle) but
    // the person no longer counts as active.
    s.clock.advance(2 * 60);
    assert_eq!(host.candidates().await.unwrap().len(), 0);
    assert_eq!(
        c.get("/api/v1/auth/session").await.status,
        StatusCode::OK,
        "the session is live"
    );
    // That request refreshed it: active again.
    assert_eq!(host.candidates().await.unwrap().len(), 1);
    s.clock.advance(ACTIVE_WINDOW_SECONDS + 1);
    assert_eq!(host.candidates().await.unwrap().len(), 0);
    // A sync of an idle person's account is skipped, not attempted.
    assert_eq!(host.sync(key).await, Attempt::Skipped);
    // Signing out ends it at once.
    c.get("/api/v1/auth/session").await;
    assert_eq!(host.candidates().await.unwrap().len(), 1);
    let r = c.post("/api/v1/auth/logout", &serde_json::json!({})).await;
    assert!(r.status.is_success(), "{}", r.body);
    assert_eq!(host.candidates().await.unwrap().len(), 0);
}

/// `0` turns background sync off (the server binary then starts no loop);
/// the loop can be stopped while idle, and started again once stopped.
#[tokio::test]
async fn zero_minutes_is_off_and_an_idle_loop_stops() {
    let s = TestServer::new();
    s.set_up().await;
    let limits = wemailit_core::EngineLimits::default();
    assert!(BackgroundOptions::every_minutes(0, &limits).is_none());
    // What `main` calls with WEMAILIT_BACKGROUND_SYNC_MINUTES=0.
    assert!(s
        .state
        .start_configured_background_sync(0, &limits)
        .unwrap()
        .is_none());
    assert!(!s.state.background_sync_running());
    let configured = s
        .state
        .start_configured_background_sync(5, &limits)
        .unwrap()
        .expect("5 minutes starts it");
    assert!(s.state.background_sync_running());
    configured.stop().await;
    assert!(!s.state.background_sync_running());
    let options = BackgroundOptions::every_minutes(5, &limits).unwrap();
    let background: BackgroundSync<Key> = s.state.start_background_sync(&options).unwrap();
    assert!(s.state.start_background_sync(&options).is_err());
    tokio::time::timeout(DEADLINE, background.stop())
        .await
        .expect("an idle loop stops");
    let again = s.state.start_background_sync(&options).unwrap();
    again.stop().await;
}

/// The version of Carl's stored mailbox password.
async fn carl_version(s: &TestServer) -> i64 {
    count(
        s,
        "SELECT version FROM mail_secrets WHERE kind = 'imap-password' \
         AND user_id = (SELECT id FROM users WHERE email = 'carl@example.com')",
    )
    .await
}

/// A Sync that joined a background sync which started with an old password:
/// a Mailbox Login with the new password meanwhile ends the background sync
/// and the Sync runs itself with the new one, so neither the new password nor
/// the new session is touched (the old password's refusal arrives only after
/// that). A joined refusal of the password still stored is handled as on
/// Sync, for that version, and audited as met by a background sync.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joined_refusal_of_an_old_password_keeps_the_new_one() {
    let (fake, s) = mailfake::start().await;
    s.add_user("carl@example.com", USER_PASSWORD).await;
    fake.add_user("carl@example.com", "Carl-Mailbox-Old-1");
    let mut first = s.client();
    assert_eq!(
        first
            .login_mailbox("carl@example.com", "Carl-Mailbox-Old-1")
            .await
            .status,
        StatusCode::OK
    );
    let carl = public_id(&s, "carl@example.com").await;
    let old = carl_version(&s).await;

    // The background sync's login with the old password is held, and the
    // password changes on the mail server.
    let (reached, release) = fake.hold("AUTHENTICATE");
    let background = s.state.start_background_sync(&once()).unwrap();
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("a background sync started");
    fake.add_user("carl@example.com", "Carl-Mailbox-New-2");
    // Carl presses Sync (it joins), then signs in with the new password.
    let mut second = s.client();
    let (r, ()) = tokio::join!(sync_account(&mut first), async {
        wait_until("the Sync joined", || {
            s.state.joined_background_syncs(&carl) == 1
        })
        .await;
        let login = second
            .login_mailbox("carl@example.com", "Carl-Mailbox-New-2")
            .await;
        assert_eq!(login.status, StatusCode::OK, "{}", login.body);
        // The old password's login is answered (refused) only now.
        release.notify_one();
    });
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "completed");
    assert_eq!(stored_passwords(&s).await, 1);
    let new = carl_version(&s).await;
    assert_ne!(new, old, "the new password is stored");
    assert_eq!(
        second.get("/api/v1/auth/session").await.status,
        StatusCode::OK
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'mail.password_rejected'"
        )
        .await,
        0
    );
    background.stop().await;

    // The password changes again: a Sync that joins the background sync's
    // refusal of the stored password deletes it and ends the session.
    let (reached, release) = fake.hold("AUTHENTICATE");
    fake.add_user("carl@example.com", "Carl-Mailbox-Newer-3");
    let background = s.state.start_background_sync(&once()).unwrap();
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("a background sync started");
    let (r, ()) = tokio::join!(sync_account(&mut second), async {
        wait_until("the Sync joined", || {
            s.state.joined_background_syncs(&carl) == 1
        })
        .await;
        release.notify_one();
    });
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthenticated"),
        "{}",
        r.body
    );
    assert_eq!(stored_passwords(&s).await, 0);
    assert_eq!(
        second.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'mail.password_rejected' \
             AND json_extract(details, '$.background') = 1 \
             AND json_extract(details, '$.passwordsDeleted') = 1"
        )
        .await,
        1
    );
    background.stop().await;
}

/// Background refusals of two accounts of one person get an audit entry
/// each; repeats of one account are merged into its entry.
#[tokio::test]
async fn background_refusals_of_two_accounts_get_an_entry_each() {
    let s = TestServer::new();
    s.set_up().await;
    let now = s.clock.now();
    s.state
        .db()
        .call(move |c| {
            for account in [1, 2, 1] {
                wemailit_server::store::audit_coalesced_for_account(
                    c,
                    &wemailit_server::store::NewAudit {
                        actor_user_id: None,
                        actor: "background-sync",
                        action: "mail.background_password_refused",
                        client_ip: None,
                        details: serde_json::json!({
                            "target": "carl@example.com",
                            "account": account,
                        }),
                    },
                    "carl@example.com",
                    account,
                    now,
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let entries: Vec<(i64, i64)> = s
        .state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT json_extract(details, '$.account'), json_extract(details, '$.count') \
                 FROM audit_log WHERE action = 'mail.background_password_refused' ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
        .unwrap();
    assert_eq!(entries, vec![(1, 2), (2, 1)]);
}

/// A Sync pressed with the old password whose refusal arrives after a Mailbox
/// Login with a new password stored it (time passing in between, so the new
/// session is older than the new password): nothing is deleted, the new
/// session is kept, the answer is a retryable `502`, and the audit log
/// records `mail.password_refusal_stale`. A Sync of a joined background
/// sync's refusal goes through the same check (the same transaction).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_refusal_of_an_old_password_keeps_the_new_session() {
    let (fake, s) = mailfake::start().await;
    s.add_user("carl@example.com", USER_PASSWORD).await;
    fake.add_user("carl@example.com", "Carl-Mailbox-Old-1");
    let mut first = s.client();
    assert_eq!(
        first
            .login_mailbox("carl@example.com", "Carl-Mailbox-Old-1")
            .await
            .status,
        StatusCode::OK
    );
    let old = carl_version(&s).await;
    let (reached, release) = fake.hold("AUTHENTICATE");
    let mut second = s.client();
    let (r, ()) = tokio::join!(sync_account(&mut first), async {
        tokio::time::timeout(DEADLINE, reached.notified())
            .await
            .expect("the Sync signs in");
        // The password changes on the mail server, and Carl signs in with the
        // new one; the clock moves on while that sign-in is checked.
        fake.add_user("carl@example.com", "Carl-Mailbox-New-2");
        let (checking, checked) = fake.hold("AUTHENTICATE");
        let (login, ()) = tokio::join!(
            second.login_mailbox("carl@example.com", "Carl-Mailbox-New-2"),
            async {
                tokio::time::timeout(DEADLINE, checking.notified())
                    .await
                    .expect("the Mailbox Login is checked");
                s.clock.advance(10);
                checked.notify_one();
            }
        );
        assert_eq!(login.status, StatusCode::OK, "{}", login.body);
        // The refusal of the old password is answered only now.
        release.notify_one();
    });
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_GATEWAY, "mail_server_unavailable"),
        "{}",
        r.body
    );
    assert_eq!(stored_passwords(&s).await, 1);
    assert_ne!(carl_version(&s).await, old, "the new password is kept");
    assert_eq!(
        second.get("/api/v1/auth/session").await.status,
        StatusCode::OK,
        "the new session is kept"
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'mail.password_rejected'"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'mail.password_refusal_stale' \
             AND json_extract(details, '$.background') = 0"
        )
        .await,
        1
    );
    // Pressed again, the Sync works with the new password.
    let r = sync_account(&mut second).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// A Sync that waited for the person's running Sync is checked again once it
/// gets the slot: its session ended meanwhile, so it answers `401` and never
/// signs in to the mail server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_sync_whose_session_ended_does_not_run() {
    let (fake, s) = mailfake::start().await;
    s.add_user("carl@example.com", USER_PASSWORD).await;
    fake.add_user("carl@example.com", "Carl-Mailbox-Old-1");
    let mut mailbox = s.client();
    assert_eq!(
        mailbox
            .login_mailbox("carl@example.com", "Carl-Mailbox-Old-1")
            .await
            .status,
        StatusCode::OK
    );
    let mut local = s.client();
    assert_eq!(
        local.login("carl@example.com", USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let carl = public_id(&s, "carl@example.com").await;
    let (reached, release) = fake.hold("LIST");
    let mut logins = 0;
    let (running, waiting) = tokio::join!(sync_account(&mut mailbox), async {
        tokio::time::timeout(DEADLINE, reached.notified())
            .await
            .expect("the first Sync runs");
        logins = fake.logins();
        let (r, ()) = tokio::join!(sync_inbox(&mut local), async {
            wait_until("the second Sync waits", || {
                s.state.waiting_syncs(&carl) == 1
            })
            .await;
            // The local session ends (as a revocation does) while it waits.
            let ended = s
                .state
                .db()
                .call(|c| {
                    Ok(c.execute(
                        "DELETE FROM sessions WHERE method = 'local_accounts' AND user_id = \
                         (SELECT id FROM users WHERE email = 'carl@example.com')",
                        [],
                    )?)
                })
                .await
                .unwrap();
            assert_eq!(ended, 1);
            release.notify_one();
        });
        r
    });
    assert_eq!(running.status, StatusCode::OK, "{}", running.body);
    assert_eq!(
        (waiting.status, waiting.code().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthenticated"),
        "{}",
        waiting.body
    );
    assert_eq!(fake.logins(), logins, "the waiting Sync never signed in");
    assert_eq!(s.state.waiting_syncs(&carl), 0);
}
