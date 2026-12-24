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
    BackgroundOptions, Key, ServerHost, ACTIVE_WINDOW_SECONDS, AUTH_RECHECK, OPEN_WINDOW_SECONDS,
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
                |r| r.get::<String>(0),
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
        .call(move |c| Ok(c.query_row(sql, [], |r| r.get::<i64>(0))?))
        .await
        .unwrap()
}

async fn stored_passwords(s: &TestServer) -> i64 {
    count(s, "SELECT COUNT(*) FROM mail_secrets").await
}

/// A Sync of the person's first account. The sign-in may answer before
/// Mailbox Login added the account: this waits for it ([`Client::first_account`]).
async fn sync_account(c: &mut Client<'_>) -> common::Res {
    let id = c.first_account().await;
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
        "SELECT COALESCE(SUM((details::jsonb ->> 'count')::bigint), 0)::bigint FROM audit_log \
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

/// An unlinked (hidden) account takes no part in background sync: it is not a
/// candidate, and a sync of it is skipped without a login (Link Mailbox code
/// review, Low).
#[tokio::test]
async fn background_sync_skips_unlinked_accounts() {
    let (fake, s) = mailfake::start().await;
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    let mut c = s.client();
    assert_eq!(
        c.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let list = host.candidates().await.unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    let key: Key = list[0].key;
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    c.confirm_password(ADA_PASSWORD).await;
    let r = c
        .post(
            &format!("/api/v1/account/mailbox/{id}/unlink"),
            &serde_json::json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(host.candidates().await.unwrap().len(), 0);
    let logins = fake.logins();
    assert_eq!(host.sync(key).await, Attempt::Skipped);
    assert_eq!(fake.logins(), logins, "no login was tried");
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
             AND details::jsonb ->> 'background' IN ('true', '1') \
             AND details::jsonb ->> 'passwordsDeleted' IN ('true', '1')"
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
                "SELECT (details::jsonb ->> 'account')::bigint, (details::jsonb ->> 'count')::bigint \
                 FROM audit_log WHERE action = 'mail.background_password_refused' ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<wemailit_sql::Result<Vec<_>>>()?;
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
             AND details::jsonb ->> 'background' IN ('false', '0')"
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

// ---------------------------------------------------------------------------
// How often mail syncs by itself (Settings, Mail)
// ---------------------------------------------------------------------------

const SETTINGS: &str = "/api/v1/mail/sync-settings";
const STATUS: &str = "/api/v1/mail/sync-status";

fn choice(name: &str) -> serde_json::Value {
    serde_json::json!({ "choice": name })
}

fn choice_names(settings: &serde_json::Value) -> Vec<String> {
    settings["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["choice"].as_str().unwrap().to_owned())
        .collect()
}

/// Each person reads and sets only their own choice; the body is checked
/// strictly (exact names, no other fields, JSON only, the CSRF token); a
/// choice more frequent than the server's interval is not offered and is
/// refused; nothing is readable without a session.
#[tokio::test]
async fn the_sync_choice_is_each_persons_own_and_checked_strictly() {
    let (_fake, s) = mailfake::start().await;
    let mut ada = s.client();
    let mut bea = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    assert_eq!(
        bea.login_mailbox(mailfake::BEA, mailfake::BEA_PASSWORD)
            .await
            .status,
        StatusCode::OK
    );

    // Background sync off: the choice is kept, and the server says it does
    // not sync by itself.
    let off = ada.get(SETTINGS).await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.body);
    let off = off.json();
    assert_eq!(off["choice"], "every5");
    assert_eq!(off["serverMinutes"], serde_json::Value::Null);
    assert_eq!(
        choice_names(&off),
        ["every5", "every15", "every30", "manual"]
    );

    let saved = ada.put(SETTINGS, &choice("every30")).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(saved.json()["choice"], "every30");
    assert_eq!(ada.get(SETTINGS).await.json()["choice"], "every30");
    // Bea's is her own.
    assert_eq!(bea.get(SETTINGS).await.json()["choice"], "every5");
    let r = bea.put(SETTINGS, &choice("manual")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(ada.get(SETTINGS).await.json()["choice"], "every30");
    let stored = count(&s, "SELECT COUNT(*) FROM mail_sync_choices").await;
    assert_eq!(stored, 2);

    // Strict bodies: nothing changes.
    for bad in [
        serde_json::json!({ "choice": "every10" }),
        serde_json::json!({ "choice": "Every5" }),
        serde_json::json!({ "choice": 5 }),
        serde_json::json!({ "choice": "every5", "userId": 1 }),
        serde_json::json!({}),
        serde_json::json!(["every5"]),
    ] {
        let r = ada.put(SETTINGS, &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    let r = ada
        .send(
            Method::PUT,
            SETTINGS,
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);
    let token = ada.csrf.take();
    let r = ada.put(SETTINGS, &choice("every5")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    ada.csrf = token;
    assert_eq!(ada.get(SETTINGS).await.json()["choice"], "every30");

    // Without a session: nothing.
    let mut nobody = s.client();
    assert_eq!(nobody.get(SETTINGS).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(nobody.get(STATUS).await.status, StatusCode::UNAUTHORIZED);
    let r = nobody.put(SETTINGS, &choice("manual")).await;
    assert!(
        [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN].contains(&r.status),
        "{}",
        r.body
    );

    // A server that syncs every 15 minutes offers nothing more often, shows
    // Every 5 Minutes as what it is (every 15), and refuses it.
    let limits = wemailit_core::EngineLimits::default();
    let options = BackgroundOptions::every_minutes(15, &limits).unwrap();
    let background = s.state.start_background_sync(&options).unwrap();
    let r = ada.put(SETTINGS, &choice("every5")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["choice"]);
    assert_eq!(r.json()["fields"][0]["code"], "not_offered");
    let fifteen = bea.put(SETTINGS, &choice("every15")).await.json();
    assert_eq!(fifteen["serverMinutes"], 15);
    assert_eq!(choice_names(&fifteen), ["every15", "every30", "manual"]);
    assert_eq!(fifteen["choices"][0]["minutes"], 15);
    background.stop().await;
}

/// The status says when mail last synced and when it syncs next, for the
/// person's own accounts; "Only When I Press Sync" takes the person out of
/// background sync (nothing planned, nothing synced by itself) while others
/// go on; Sync pressed still works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_choice_decides_what_syncs_by_itself_and_the_status_says_when() {
    let (fake, s) = mailfake::start().await;
    let mut ada = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    // Not running yet: nothing synced, nothing planned.
    let status = ada.get(STATUS).await;
    assert_eq!(status.status, StatusCode::OK, "{}", status.body);
    let status = status.json();
    assert_eq!(status["running"], false);
    assert_eq!(status["lastSyncedAt"], serde_json::Value::Null);
    assert_eq!(status["nextSyncAt"], serde_json::Value::Null);

    // The server's interval is one second here. The default (Every 5
    // Minutes) follows the server when it is more frequent; Ada chooses Every
    // 15 Minutes, so after the first sync her next is about 15 minutes away.
    let settings = ada.get(SETTINGS).await.json();
    assert_eq!(settings["serverMinutes"], serde_json::Value::Null);
    let r = ada.put(SETTINGS, &choice("every15")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let background = s.state.start_background_sync(&fast()).unwrap();
    wait_for_subject(&mut ada, "Quarterly Numbers").await;
    let started = std::time::Instant::now();
    let status = loop {
        let status = ada.get(STATUS).await.json();
        if status["running"] == false && status["nextSyncAt"].is_i64() {
            break status;
        }
        assert!(started.elapsed() < DEADLINE, "no next sync: {status}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(status["intervalMinutes"], 15);
    assert!(status["lastSyncedAt"].is_i64(), "{status}");
    let wait = status["nextSyncAt"].as_i64().unwrap() - s.clock.now();
    assert!((700..=1100).contains(&wait), "next in {wait} s");
    let settings = ada.get(SETTINGS).await.json();
    assert_eq!(settings["serverMinutes"], 1);
    assert_eq!(settings["choice"], "every15");
    assert_eq!(settings["choices"][0]["minutes"], 1, "{settings}");
    // Not every second: a new message does not come by itself meanwhile.
    fake.add_message("INBOX", "<later@example.org>", "Later News", "Wait.");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!inbox_subjects(&mut ada)
        .await
        .contains(&"Later News".to_owned()));

    // Bea takes part too; then Ada chooses Only When I Press Sync.
    let mut bea = s.client();
    assert_eq!(
        bea.login_mailbox(mailfake::BEA, mailfake::BEA_PASSWORD)
            .await
            .status,
        StatusCode::OK
    );
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    let both: Vec<Key> = host
        .candidates()
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.key)
        .collect();
    assert_eq!(both.len(), 2);
    let r = ada.put(SETTINGS, &choice("manual")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let list = host.candidates().await.unwrap();
    assert_eq!(list.len(), 1, "only Bea: {list:?}");
    let status = ada.get(STATUS).await.json();
    assert_eq!(status["nextSyncAt"], serde_json::Value::Null, "{status}");
    assert_eq!(status["intervalMinutes"], serde_json::Value::Null);
    // Bea made no choice: she syncs as often as the server.
    assert_eq!(bea.get(STATUS).await.json()["intervalMinutes"], 1);
    // A sync of Ada's account by itself (planned before she chose) is skipped,
    // not attempted. Only sign-ins with her password count, accepted or not:
    // Bea's own sync goes on every second and may sign in meanwhile.
    let ada_key = *both.iter().find(|k| **k != list[0].key).unwrap();
    let ada_sign_ins = || {
        let offered = fake.passwords_offered();
        offered.iter().filter(|p| *p == ADA_PASSWORD).count()
    };
    let before = ada_sign_ins();
    assert!(before > 0, "her earlier sign-ins are counted");
    assert_eq!(host.sync(ada_key).await, Attempt::Skipped);
    assert_eq!(ada_sign_ins(), before, "no sign-in was tried for Ada");
    // Sync pressed still works.
    let r = sync_account(&mut ada).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(inbox_subjects(&mut ada)
        .await
        .contains(&"Later News".to_owned()));
    background.stop().await;
    // Stopped: nothing planned.
    assert_eq!(
        bea.get(STATUS).await.json()["nextSyncAt"],
        serde_json::Value::Null
    );
}

async fn last_seen(s: &TestServer) -> i64 {
    count(
        s,
        "SELECT MAX(last_seen_at) FROM sessions s JOIN users u ON u.id = s.user_id
          WHERE u.email = 'ada@example.com'",
    )
    .await
}

/// The status poll of a visible window keeps the person in background sync
/// (so new mail keeps arriving), but it is passive: it never refreshes the
/// session, which still idles out. Once the window stops asking (hidden or
/// closed), the person drops out.
#[tokio::test]
async fn polling_the_sync_status_alone_lets_the_session_idle_out() {
    let (_fake, s) = mailfake::start().await;
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    let mut ada = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    assert_eq!(host.candidates().await.unwrap().len(), 1);
    let seen = last_seen(&s).await;

    // A poll every minute for 31 minutes: the person stays in background
    // sync, and the session was never refreshed.
    for _ in 0..31 {
        s.clock.advance(60);
        let r = ada.get(STATUS).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    assert_eq!(last_seen(&s).await, seen, "the poll refreshed the session");
    assert_eq!(host.candidates().await.unwrap().len(), 1);
    // The window is hidden or closed: out once it has not asked for a while.
    s.clock.advance(OPEN_WINDOW_SECONDS);
    assert_eq!(host.candidates().await.unwrap().len(), 1);
    s.clock.advance(1);
    assert_eq!(host.candidates().await.unwrap().len(), 0);
    // Shown again: back in at once.
    assert_eq!(ada.get(STATUS).await.status, StatusCode::OK);
    assert_eq!(host.candidates().await.unwrap().len(), 1);

    // An ordinary request is activity: refreshed, back in background sync.
    let r = ada.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(last_seen(&s).await > seen);
    assert_eq!(host.candidates().await.unwrap().len(), 1);

    // Then only polls until the idle time has passed: signed out.
    let idle = wemailit_server::api::auth::STANDARD_IDLE;
    let mut waited = 0;
    while waited <= idle {
        s.clock.advance(600);
        waited += 600;
        let r = ada.get(STATUS).await;
        if waited <= idle - 600 {
            assert_eq!(r.status, StatusCode::OK, "after {waited} s: {}", r.body);
        }
    }
    assert_eq!(ada.get(STATUS).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        ada.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(host.candidates().await.unwrap().len(), 0);
}

/// Opening the mail window brings a person who had dropped out back at once,
/// not at the loop's next refresh (an hour away here): mail that arrived
/// meanwhile is there without Sync and without any other request.
#[tokio::test]
async fn opening_the_window_syncs_at_once() {
    let (fake, s) = mailfake::start().await;
    let mut ada = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    s.clock.advance(ACTIVE_WINDOW_SECONDS + 1);
    let mut options = once();
    options.schedule.refresh = Duration::from_hours(1);
    let sync = s.state.start_background_sync(&options).unwrap();
    // The loop read its people: nobody takes part, nobody is synced.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let logins = fake.logins();
    assert_eq!(ada.get(STATUS).await.status, StatusCode::OK);
    wait_until("the opened window's account did not sync", || {
        fake.logins() > logins
    })
    .await;
    sync.stop().await;
}

/// The header the mail window sends on the reads it makes by itself.
const PASSIVE: (&str, &str) = ("x-passive-request", "1");

/// A request with one extra header: method, path, body, header.
type Case<'a> = (
    Method,
    &'a str,
    Option<&'a serde_json::Value>,
    (&'a str, &'a str),
);

/// What the mail window loads again after a sync by itself: the accounts, the
/// first account's folders, the Inbox's conversations and its first
/// conversation. Also answers that conversation's first message id.
async fn window_reads(c: &mut Client<'_>) -> (Vec<String>, String) {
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
    let list = format!("/api/v1/mail/folders/{inbox}/conversations?offset=0&limit=100");
    let page = c.get(&list).await.json();
    let conversation = page["items"][0]["id"].as_str().unwrap().to_owned();
    let one = format!("/api/v1/mail/conversations/{conversation}");
    let message = c.get(&one).await.json()["messages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (
        vec![
            "/api/v1/mail/accounts".to_owned(),
            format!("/api/v1/mail/accounts/{account}/folders"),
            list,
            one,
        ],
        message,
    )
}

/// An unattended window with mail arriving: it asks the status and loads its
/// lists and the open conversation again, marking those reads with
/// `X-Passive-Request: 1`. None of it refreshes the session, so it idles out
/// and then leaves background sync, as with the status poll alone.
#[tokio::test]
async fn status_polls_and_marked_reads_alone_let_the_session_idle_out() {
    let (_fake, s) = mailfake::start().await;
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    let mut ada = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let r = sync_account(&mut ada).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (reads, _) = window_reads(&mut ada).await;
    let seen = last_seen(&s).await;

    let idle = wemailit_server::api::auth::STANDARD_IDLE;
    let mut elapsed = 0;
    while elapsed + 60 < idle {
        s.clock.advance(60);
        elapsed += 60;
        assert_eq!(ada.get(STATUS).await.status, StatusCode::OK);
        for path in &reads {
            let r = ada.send(Method::GET, path, None, &[PASSIVE]).await;
            assert_eq!(
                r.status,
                StatusCode::OK,
                "{path} after {elapsed} s: {}",
                r.body
            );
        }
        if elapsed == 31 * 60 {
            assert_eq!(host.candidates().await.unwrap().len(), 1);
        }
    }
    assert_eq!(
        last_seen(&s).await,
        seen,
        "a marked read refreshed the session"
    );
    s.clock.advance(120);
    for path in &reads {
        let r = ada.send(Method::GET, path, None, &[PASSIVE]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(
        ada.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(host.candidates().await.unwrap().len(), 0);
}

/// The same reads without the header are ordinary: they keep the session
/// alive and the person in background sync.
#[tokio::test]
async fn the_same_reads_unmarked_keep_the_session_alive() {
    let (_fake, s) = mailfake::start().await;
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    let mut ada = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let r = sync_account(&mut ada).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (reads, _) = window_reads(&mut ada).await;
    let seen = last_seen(&s).await;

    let idle = wemailit_server::api::auth::STANDARD_IDLE;
    let mut elapsed = 0;
    while elapsed <= idle + 600 {
        s.clock.advance(600);
        elapsed += 600;
        assert_eq!(ada.get(STATUS).await.status, StatusCode::OK);
        for path in &reads {
            let r = ada.get(path).await;
            assert_eq!(
                r.status,
                StatusCode::OK,
                "{path} after {elapsed} s: {}",
                r.body
            );
        }
    }
    assert!(last_seen(&s).await > seen);
    assert_eq!(ada.get("/api/v1/auth/session").await.status, StatusCode::OK);
    assert_eq!(host.candidates().await.unwrap().len(), 1);
}

/// `X-Passive-Request` counts only on a GET to one of the marked reads, with
/// the value `1`: every other route and method, and any other value, refresh
/// the session as usual. It never lets a refused request through.
#[tokio::test]
async fn the_passive_header_is_ignored_everywhere_else_and_weakens_nothing() {
    let (_fake, s) = mailfake::start().await;
    let mut ada = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let r = sync_account(&mut ada).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (reads, message) = window_reads(&mut ada).await;
    let accounts = ada.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();

    let every5 = choice("every5");
    let body = format!("/api/v1/mail/messages/{message}/body");
    let sync = format!("/api/v1/mail/accounts/{account}/sync");
    let cases: Vec<Case<'_>> = vec![
        // Not mail.
        (Method::GET, "/api/v1/auth/session", None, PASSIVE),
        // Mail reads that are not marked.
        (Method::GET, "/api/v1/mail/limits", None, PASSIVE),
        (Method::GET, SETTINGS, None, PASSIVE),
        (Method::GET, body.as_str(), None, PASSIVE),
        // Not GET.
        (Method::PUT, SETTINGS, Some(&every5), PASSIVE),
        (Method::POST, sync.as_str(), None, PASSIVE),
        (Method::HEAD, reads[0].as_str(), None, PASSIVE),
        // Another value.
        (
            Method::GET,
            reads[0].as_str(),
            None,
            ("x-passive-request", "yes"),
        ),
        (
            Method::GET,
            reads[2].as_str(),
            None,
            ("x-passive-request", "true"),
        ),
    ];
    for (method, path, body, header) in cases {
        s.clock.advance(120);
        let before = last_seen(&s).await;
        let r = ada.send(method.clone(), path, body, &[header]).await;
        assert!(
            r.status.is_success(),
            "{method} {path}: {} {}",
            r.status,
            r.body
        );
        assert!(
            last_seen(&s).await > before,
            "{method} {path} with {header:?} did not refresh the session"
        );
    }

    // A marked read from another site is still refused, before the session.
    for path in &reads {
        let r = ada
            .send(
                Method::GET,
                path,
                None,
                &[PASSIVE, ("sec-fetch-site", "cross-site")],
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    // A marked read without a session is refused.
    let mut nobody = s.client();
    for path in &reads {
        let r = nobody.send(Method::GET, path, None, &[PASSIVE]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // A marked POST still needs its CSRF token.
    let token = ada.csrf.take();
    let r = ada.send(Method::POST, &sync, None, &[PASSIVE]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    ada.csrf = token;
}

/// The change marker moves on only when a sync changed stored mail, so an
/// open window does not load its lists again after a sync that found nothing.
#[tokio::test]
async fn the_change_marker_moves_only_when_a_sync_changed_mail() {
    let (fake, s) = mailfake::start().await;
    let mut ada = s.client();
    assert_eq!(
        ada.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let marker = |v: &serde_json::Value| v["changeMarker"].as_str().unwrap().to_owned();
    let before = marker(&ada.get(STATUS).await.json());
    let r = sync_account(&mut ada).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let first = marker(&ada.get(STATUS).await.json());
    assert_ne!(first, before, "the first sync stored mail");
    // Nothing new on the mail server: the same marker.
    let r = sync_account(&mut ada).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(marker(&ada.get(STATUS).await.json()), first);
    // New mail: it moves on.
    fake.add_message("INBOX", "<marker@example.org>", "Marker News", "New.");
    let r = sync_inbox(&mut ada).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_ne!(marker(&ada.get(STATUS).await.json()), first);
    // No problems while nothing failed.
    assert_eq!(
        ada.get(STATUS).await.json()["problems"],
        serde_json::json!([])
    );
}
