//! The watcher planner ([`Watches`]) with exact instants, and the background
//! loop's watchers with a fake host on Tokio's paused clock: no test here
//! sleeps in real time.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::*;
use crate::background::{
    Attempt, BackgroundHost, BackgroundSync, BackgroundSyncConfig, Candidate,
    CandidatesUnavailable, Schedule,
};

const SEC: Duration = Duration::from_secs(1);
const MIN: Duration = Duration::from_mins(1);

fn timing() -> WatchTiming {
    WatchTiming {
        retry: WATCH_RETRY,
        max_backoff: Duration::from_hours(1),
        jitter_percent: 10,
    }
}

/// Whether `at` is `base` after `from`, give or take `percent` %.
fn within(at: Instant, from: Instant, base: Duration, percent: u32) -> bool {
    let wait = at.saturating_duration_since(from);
    let span = base * percent / 100;
    wait + span >= base && wait <= base + span
}

/// A planner whose accounts all synced with the credentials of `wanted`.
fn synced_planner(now: Instant, wanted: &[(u32, u64)], seed: u64) -> Watches<u32> {
    let mut w: Watches<u32> = Watches::new(timing(), seed);
    for (key, credential) in wanted {
        w.synced(key, now, *credential);
    }
    w
}

#[tokio::test(start_paused = true)]
async fn the_planner_starts_what_is_wanted_up_to_the_cap_and_stops_the_rest() {
    let now = Instant::now();
    let wanted = [(1, 10), (2, 20), (3, 30)];
    let mut w = synced_planner(now, &wanted, 1);
    let plan = w.plan(now, &wanted, |_| true, 2);
    assert_eq!(plan.start, vec![(1, 10), (2, 20)]);
    assert_eq!(plan.stop, Vec::<u32>::new());
    assert_eq!(w.running(), 2);
    // Nothing more while two run, also not twice for the same account.
    let plan = w.plan(now, &wanted, |_| true, 2);
    assert_eq!(plan, WatchPlan::default());
    // Account 1 leaves, account 2's password changes: both are stopped once.
    let plan = w.plan(now, &[(2, 21), (3, 30)], |_| true, 2);
    let mut stop = plan.stop.clone();
    stop.sort_unstable();
    assert_eq!(stop, vec![1, 2]);
    assert_eq!(plan.start, Vec::new(), "still two running until they end");
    assert_eq!(
        w.plan(now, &[(2, 21), (3, 30)], |_| true, 2).stop,
        Vec::<u32>::new()
    );
    // Once they ended, 3 starts; 2 only once a sync worked with the new
    // credential (finding L4: never a watcher with an untried password).
    assert_eq!(w.finished(&1, now, Watched::Stopped), None);
    assert_eq!(w.finished(&2, now, Watched::Stopped), None);
    let plan = w.plan(now, &[(2, 21), (3, 30)], |_| true, 2);
    assert_eq!(plan.start, vec![(3, 30)]);
    w.synced(&2, now, 21);
    let plan = w.plan(now, &[(2, 21), (3, 30)], |_| true, 2);
    assert_eq!(plan.start, vec![(2, 21)]);
    // With no cap left (0), nothing starts at all.
    let mut none = synced_planner(now, &wanted, 1);
    assert_eq!(none.plan(now, &wanted, |_| true, 0), WatchPlan::default());
    // An account that never synced is not watched.
    let mut fresh: Watches<u32> = Watches::new(timing(), 1);
    assert_eq!(fresh.plan(now, &wanted, |_| true, 4), WatchPlan::default());
}

#[tokio::test(start_paused = true)]
async fn stopped_starts_again_at_once_and_restart_or_a_failed_setup_waits_for_a_sync() {
    let now = Instant::now();
    let wanted = [(1, 1), (2, 2), (3, 3)];
    let mut w = synced_planner(now, &wanted, 2);
    assert_eq!(w.plan(now, &wanted, |_| true, 4).start.len(), 3);
    // Asked to stop (also before it reached the engine, finding L1): may
    // start at once.
    w.finished(&1, now, Watched::Stopped);
    // Password or servers changed, or it failed before reaching IDLE after
    // sending the password (finding M2): not before the next sync.
    w.finished(&2, now, Watched::Restart);
    w.finished(&3, now, Watched::AwaitSync);
    let later = now + Duration::from_hours(3);
    assert_eq!(w.plan(later, &wanted, |_| true, 4).start, vec![(1, 1)]);
    assert_eq!(w.next_wake(later), None);
    w.synced(&2, later, 2);
    w.synced(&3, later, 3);
    assert_eq!(
        w.plan(later, &wanted, |_| true, 4).start,
        vec![(2, 2), (3, 3)]
    );
}

#[tokio::test(start_paused = true)]
async fn a_failing_watcher_backs_off_and_a_healthy_one_starts_over() {
    let start = Instant::now();
    let mut w = synced_planner(start, &[(1, 1)], 7);
    let mut now = start;
    w.plan(now, &[(1, 1)], |_| true, 4);
    for n in 0..8u32 {
        assert_eq!(w.finished(&1, now, Watched::Failed), None);
        assert_eq!(w.failures(&1), Some(n + 1));
        let wake = w.next_wake(now).expect("it waits");
        let base = (WATCH_RETRY * 2u32.pow(n)).min(Duration::from_hours(1));
        assert!(
            within(wake, now, base, 10),
            "failure {}: {:?}",
            n + 1,
            wake - now
        );
        // Not before its time.
        assert_eq!(w.plan(wake - SEC, &[(1, 1)], |_| true, 4).start, Vec::new());
        now = wake;
        assert_eq!(w.plan(now, &[(1, 1)], |_| true, 4).start, vec![(1, 1)]);
    }
    // One that watched for a while counts as failing for the first time.
    now += WATCH_HEALTHY;
    w.finished(&1, now, Watched::Failed);
    assert_eq!(w.failures(&1), Some(1));
    let wake = w.next_wake(now).unwrap();
    assert!(within(wake, now, WATCH_RETRY, 10));
}

#[tokio::test(start_paused = true)]
async fn not_offered_waits_for_a_sync_and_a_refusal_hands_back_its_credential() {
    let now = Instant::now();
    let mut w = synced_planner(now, &[(1, 5), (2, 6)], 3);
    w.plan(now, &[(1, 5), (2, 6)], |_| true, 4);
    w.finished(&1, now, Watched::NotOffered);
    // Not started again, however long, until the account synced.
    assert_eq!(
        w.plan(now + Duration::from_hours(5), &[(1, 5)], |_| true, 4)
            .start,
        Vec::new()
    );
    assert_eq!(w.next_wake(now), None);
    w.synced(&1, now + MIN, 5);
    assert_eq!(
        w.plan(now + MIN, &[(1, 5)], |_| true, 4).start,
        vec![(1, 5)]
    );
    // A refused password: the credential it started with comes back, and it
    // is not tried again until a sync worked.
    assert_eq!(w.finished(&2, now, Watched::PasswordRefused), Some(6));
    assert_eq!(
        w.plan(now + Duration::from_hours(5), &[(2, 7)], |_| true, 4)
            .start,
        Vec::new()
    );
    // Accounts the schedule no longer holds are forgotten.
    w.plan(now, &[], |k| *k != 2, 4);
    assert_eq!(w.failures(&2), None);
}

#[tokio::test(start_paused = true)]
async fn a_change_makes_the_sync_due_after_the_debounce_but_never_bypasses_backoff() {
    let mut config = BackgroundSyncConfig::every(Duration::from_hours(1));
    config.first_spread = Duration::ZERO;
    config.first_delay = Duration::ZERO;
    config.max_parallel = 2;
    let mut s: Schedule<u32> = Schedule::new(config, 9);
    let start = Instant::now();
    let candidate = |key| Candidate {
        key,
        group: format!("g{key}"),
        ready: true,
        credential: 1,
        interval: None,
    };
    s.update(start, [candidate(1), candidate(2)]);
    assert_eq!(s.take_due(start).len(), 2);
    s.finish(&1, start, Attempt::Synced);
    s.finish(&2, start, Attempt::Failed);
    // Within the gap after the last sync: due at its end.
    s.changed(&1, start + SEC, None);
    assert_eq!(s.state(&1).unwrap().due, start + WATCH_MIN_GAP);
    // Later: after the debounce.
    let later = start + 10 * MIN;
    assert_eq!(s.take_due(start + WATCH_MIN_GAP), vec![1]);
    s.finish(&1, start + WATCH_MIN_GAP, Attempt::Synced);
    s.changed(&1, later, None);
    assert_eq!(s.state(&1).unwrap().due, later + WATCH_DEBOUNCE);
    // Backing off after a failure: the wait stands.
    let due = s.state(&2).unwrap().due;
    s.changed(&2, later, None);
    assert_eq!(s.state(&2).unwrap().due, due);
    // A change while it syncs: once more, the gap after the sync.
    let at = later + WATCH_DEBOUNCE;
    assert_eq!(s.take_due(at), vec![1]);
    s.changed(&1, at + SEC, None);
    s.finish(&1, at + 5 * SEC, Attempt::Synced);
    assert_eq!(s.state(&1).unwrap().due, at + 5 * SEC + WATCH_MIN_GAP);
    // A refusal met by a watcher parks the account like a sync's, unless the
    // password changed meanwhile.
    s.refused_while_watching(&1, at + MIN, 0);
    assert!(!s.state(&1).unwrap().parked, "another credential");
    s.refused_while_watching(&1, at + MIN, 1);
    assert!(s.state(&1).unwrap().parked);
    assert!(s.watchable().iter().all(|(k, _)| *k != 1));
}

fn one_account_schedule() -> (Schedule<u32>, Instant) {
    let mut config = BackgroundSyncConfig::every(Duration::from_hours(1));
    config.first_spread = Duration::ZERO;
    config.first_delay = Duration::ZERO;
    let mut s: Schedule<u32> = Schedule::new(config, 4);
    let start = Instant::now();
    s.update(
        start,
        [Candidate {
            key: 1,
            group: "g".into(),
            ready: true,
            credential: 1,
            interval: None,
        }],
    );
    assert_eq!(s.take_due(start), vec![1]);
    s.finish(&1, start + SEC, Attempt::Synced);
    (s, start + SEC)
}

#[tokio::test(start_paused = true)]
async fn a_change_during_a_pressed_sync_or_one_given_way_is_never_lost() {
    // Finding H2, path 1: a Sync the person pressed runs (the loop does not
    // know); a change comes after it read the Inbox and makes the account
    // due; the background sync finds the lock held (busy); the pressed sync
    // then ends.
    let (mut s, t0) = one_account_schedule();
    let change = t0 + 10 * MIN;
    s.changed(&1, change, None);
    assert_eq!(s.state(&1).unwrap().due, change + WATCH_DEBOUNCE);
    assert_eq!(s.take_due(change + WATCH_DEBOUNCE), vec![1]);
    s.finish(&1, change + WATCH_DEBOUNCE, Attempt::Busy);
    let pressed_end = change + 20 * SEC;
    s.manual_synced(&1, pressed_end);
    // Not an hour: the gap after the pressed sync.
    assert_eq!(s.state(&1).unwrap().due, pressed_end + WATCH_MIN_GAP);
    // That background sync started after the change: covered, and the next
    // pressed sync plans the full interval again.
    let at = pressed_end + WATCH_MIN_GAP;
    assert_eq!(s.take_due(at), vec![1]);
    s.finish(&1, at + SEC, Attempt::Synced);
    assert!(s.state(&1).unwrap().due >= at + SEC + 50 * MIN);
    s.manual_synced(&1, at + 2 * SEC);
    assert!(s.state(&1).unwrap().due >= at + 2 * SEC + 50 * MIN);

    // Path 2: a background sync gives way to a pressed one while a change
    // is reported; the pressed sync's end keeps the change.
    let (mut s, t0) = one_account_schedule();
    let at = t0 + Duration::from_hours(1) + 10 * MIN;
    assert_eq!(s.take_due(at), vec![1]);
    s.changed(&1, at + SEC, None);
    s.finish(&1, at + 2 * SEC, Attempt::Busy);
    s.manual_synced(&1, at + MIN);
    assert_eq!(s.state(&1).unwrap().due, at + MIN + WATCH_MIN_GAP);

    // A failed background sync keeps its backoff, and the change stays
    // noted for the sync after it.
    let (mut s, t0) = one_account_schedule();
    let at = t0 + Duration::from_hours(1) + 10 * MIN;
    assert_eq!(s.take_due(at), vec![1]);
    s.changed(&1, at + SEC, None);
    s.finish(&1, at + 2 * SEC, Attempt::Failed);
    let backoff = s.state(&1).unwrap().due;
    assert!(backoff > at + 2 * SEC + WATCH_MIN_GAP);
    assert_eq!(s.take_due(backoff), vec![1]);
    s.finish(&1, backoff + SEC, Attempt::Synced);
    // That one started after the change: covered.
    assert!(s.state(&1).unwrap().due >= backoff + SEC + 50 * MIN);
}

#[tokio::test(start_paused = true)]
async fn wemailits_own_changes_and_pressed_syncs_hold_off_the_next_sync_by_the_gap() {
    // Finding M3: the person marks an Inbox message read; the server tells
    // the watcher; the sync waits the gap after WeMailIt's own change, not
    // the debounce.
    let (mut s, t0) = one_account_schedule();
    let own = t0 + 10 * MIN;
    s.changed(&1, own + SEC, Some(own));
    assert_eq!(s.state(&1).unwrap().due, own + WATCH_MIN_GAP);
    // A pressed sync counts as the account's last sync too.
    let (mut s, t0) = one_account_schedule();
    let pressed = t0 + 10 * MIN;
    s.manual_synced(&1, pressed);
    s.changed(&1, pressed + SEC, None);
    assert_eq!(s.state(&1).unwrap().due, pressed + WATCH_MIN_GAP);
    // A change from elsewhere long after either: the debounce.
    let (mut s, t0) = one_account_schedule();
    let later = t0 + 10 * MIN;
    s.changed(&1, later, Some(t0 + MIN));
    assert_eq!(s.state(&1).unwrap().due, later + WATCH_DEBOUNCE);
}

/// A running watcher's change report.
type Reporter = Arc<dyn Fn(Option<Instant>) + Send + Sync>;

/// A host whose watchers are counted, report changes when told, and end as
/// scripted.
struct WatchHost {
    accounts: Mutex<Vec<Candidate<u32>>>,
    syncs: Mutex<Vec<(u32, Instant)>>,
    /// Watchers started, with when.
    watches: Mutex<Vec<(u32, Instant)>>,
    /// How each watcher ends; `None`: it watches until stopped.
    answer: Mutex<Option<Watched>>,
    /// How long a scripted watcher takes to end.
    delay: Mutex<Duration>,
    /// The change reports of the watchers running now.
    reporters: Mutex<HashMap<u32, Reporter>>,
    /// Watchers that saw the stop signal and ended.
    stopped: AtomicUsize,
    running: AtomicUsize,
    /// Times the candidates were read.
    reads: AtomicUsize,
}

impl WatchHost {
    fn new(accounts: Vec<Candidate<u32>>) -> Arc<Self> {
        Arc::new(Self {
            accounts: Mutex::new(accounts),
            syncs: Mutex::new(Vec::new()),
            watches: Mutex::new(Vec::new()),
            answer: Mutex::new(None),
            delay: Mutex::new(Duration::ZERO),
            reporters: Mutex::new(HashMap::new()),
            stopped: AtomicUsize::new(0),
            running: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
        })
    }

    fn syncs_of(&self, key: u32) -> usize {
        self.syncs
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| *k == key)
            .count()
    }

    fn syncs(&self) -> usize {
        self.syncs.lock().unwrap().len()
    }

    fn watches(&self) -> usize {
        self.watches.lock().unwrap().len()
    }

    fn report(&self, key: u32) {
        let reporter = self.reporters.lock().unwrap().get(&key).cloned();
        reporter.expect("a watcher runs")(None);
    }
}

impl BackgroundHost for WatchHost {
    type Key = u32;

    fn candidates(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<Candidate<u32>>, CandidatesUnavailable>> + Send
    {
        self.reads.fetch_add(1, Ordering::SeqCst);
        std::future::ready(Ok(self.accounts.lock().unwrap().clone()))
    }

    async fn sync(&self, key: u32) -> Attempt {
        self.syncs.lock().unwrap().push((key, Instant::now()));
        tokio::time::sleep(SEC).await;
        Attempt::Synced
    }

    async fn watch(&self, key: u32, mut control: WatchControl) -> Watched {
        self.watches.lock().unwrap().push((key, Instant::now()));
        let answer = *self.answer.lock().unwrap();
        if let Some(answer) = answer {
            let delay = *self.delay.lock().unwrap();
            tokio::time::sleep(delay).await;
            return answer;
        }
        self.reporters
            .lock()
            .unwrap()
            .insert(key, control.notifier());
        self.running.fetch_add(1, Ordering::SeqCst);
        control.stopped().await;
        self.reporters.lock().unwrap().remove(&key);
        self.running.fetch_sub(1, Ordering::SeqCst);
        self.stopped.fetch_add(1, Ordering::SeqCst);
        Watched::Stopped
    }
}

fn candidate(key: u32) -> Candidate<u32> {
    Candidate {
        key,
        group: "ada".into(),
        ready: true,
        credential: 1,
        interval: None,
    }
}

/// Syncs once an hour by themselves, the first at once.
fn hourly() -> BackgroundSyncConfig {
    let mut config = BackgroundSyncConfig::every(Duration::from_hours(1));
    config.first_spread = Duration::ZERO;
    config
}

fn spawn(host: &Arc<WatchHost>, config: BackgroundSyncConfig) -> BackgroundSync<u32> {
    BackgroundSync::spawn_seeded(host.clone(), config, 5, &tokio::runtime::Handle::current())
}

#[tokio::test(start_paused = true)]
async fn a_reported_change_runs_the_sync_through_the_loop_and_shutdown_ends_the_watcher() {
    let host = WatchHost::new(vec![candidate(1)]);
    let sync = spawn(&host, hourly());
    tokio::time::sleep(10 * SEC).await;
    assert_eq!(host.syncs(), 1, "the first sync");
    assert_eq!(host.watches(), 1, "one watcher");
    assert_eq!(host.running.load(Ordering::SeqCst), 1);
    // New mail: synced after the gap since the first sync, long before the
    // hour is up.
    host.report(1);
    tokio::time::sleep(WATCH_MIN_GAP).await;
    assert_eq!(host.syncs(), 2);
    let (first, second) = {
        let syncs = host.syncs.lock().unwrap();
        (syncs[0].1, syncs[1].1)
    };
    assert!(second - first >= WATCH_MIN_GAP, "{:?}", second - first);
    // Many reports at once make one sync.
    for _ in 0..50 {
        host.report(1);
    }
    tokio::time::sleep(WATCH_MIN_GAP + 5 * SEC).await;
    assert_eq!(host.syncs(), 3);
    // Still the one watcher.
    assert_eq!(host.watches(), 1);
    // Shutdown: the watcher is asked to stop and ends before `stop` returns.
    sync.stop().await;
    assert_eq!(host.stopped.load(Ordering::SeqCst), 1);
    assert_eq!(host.running.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn turned_off_background_sync_means_no_watcher() {
    // "Only When I Press Sync" (or a person not active): no candidates.
    let host = WatchHost::new(Vec::new());
    let sync = spawn(&host, hourly());
    tokio::time::sleep(Duration::from_hours(2)).await;
    assert_eq!(host.watches(), 0);
    assert_eq!(host.syncs(), 0);
    // Turned on: watched.
    host.accounts.lock().unwrap().push(candidate(1));
    tokio::time::sleep(crate::background::REFRESH + 10 * SEC).await;
    assert_eq!(host.watches(), 1);
    assert_eq!(host.running.load(Ordering::SeqCst), 1);
    // Turned off again: the watcher is stopped at the next refresh, and none
    // starts again.
    host.accounts.lock().unwrap().clear();
    tokio::time::sleep(crate::background::REFRESH + 10 * SEC).await;
    assert_eq!(host.stopped.load(Ordering::SeqCst), 1);
    assert_eq!(host.running.load(Ordering::SeqCst), 0);
    tokio::time::sleep(Duration::from_hours(3)).await;
    assert_eq!(host.watches(), 1);
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn asking_for_a_refresh_stops_a_watcher_at_once() {
    let host = WatchHost::new(vec![candidate(1)]);
    let sync = spawn(&host, hourly());
    tokio::time::sleep(10 * SEC).await;
    assert_eq!(host.running.load(Ordering::SeqCst), 1);
    // Signed out: read again now, not at the next refresh.
    host.accounts.lock().unwrap().clear();
    sync.manual_syncs().refresh();
    tokio::time::sleep(SEC).await;
    assert_eq!(host.stopped.load(Ordering::SeqCst), 1);
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn the_loop_watches_no_account_when_watching_is_off() {
    let host = WatchHost::new(vec![candidate(1)]);
    let mut config = hourly();
    config.max_watchers = 0;
    let sync = spawn(&host, config);
    tokio::time::sleep(Duration::from_hours(2)).await;
    assert_eq!(host.watches(), 0);
    assert!(host.syncs() >= 2);
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_password_stops_the_watcher_and_parks_the_account_without_retrying() {
    let host = WatchHost::new(vec![candidate(1)]);
    *host.answer.lock().unwrap() = Some(Watched::PasswordRefused);
    // Refused after the first sync ended (a sync running then books its own
    // result).
    *host.delay.lock().unwrap() = 2 * SEC;
    let sync = spawn(&host, hourly());
    tokio::time::sleep(Duration::from_hours(5)).await;
    assert_eq!(host.watches(), 1, "never retried");
    assert_eq!(host.syncs(), 1, "the account is parked: no sync either");
    let status = sync.status().get(&1).unwrap();
    assert!(status.password_refused);
    // A new password: synced and watched again.
    *host.answer.lock().unwrap() = None;
    host.accounts.lock().unwrap()[0].credential = 2;
    tokio::time::sleep(crate::background::REFRESH + 10 * SEC).await;
    assert_eq!(host.syncs(), 2);
    assert_eq!(host.watches(), 2);
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_dropped_watcher_reconnects_with_backoff_and_jitter() {
    let host = WatchHost::new(vec![candidate(1)]);
    *host.answer.lock().unwrap() = Some(Watched::Failed);
    let sync = spawn(&host, hourly());
    tokio::time::sleep(20 * MIN).await;
    let starts: Vec<Instant> = host
        .watches
        .lock()
        .unwrap()
        .iter()
        .map(|(_, at)| *at)
        .collect();
    // 30 s, 1, 2, 4, 8 minutes: six starts in 20 minutes.
    assert_eq!(starts.len(), 6, "{starts:?}");
    for (n, pair) in starts.windows(2).enumerate() {
        let base = WATCH_RETRY * 2u32.pow(u32::try_from(n).unwrap());
        assert!(
            within(pair[1], pair[0], base, 10),
            "{n}: {:?}",
            pair[1] - pair[0]
        );
    }
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_watcher_not_offered_waits_for_the_next_sync() {
    let host = WatchHost::new(vec![candidate(1)]);
    *host.answer.lock().unwrap() = Some(Watched::NotOffered);
    let sync = spawn(&host, hourly());
    tokio::time::sleep(30 * MIN).await;
    // Tried once, after the first sync worked (never before a sync).
    assert_eq!(host.watches(), 1);
    tokio::time::sleep(Duration::from_hours(2)).await;
    // Once more after each hourly sync, never in between.
    assert_eq!(host.syncs(), 3);
    assert_eq!(host.watches(), 3);
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn one_account_flooding_reports_never_pushes_out_another_ones() {
    // Findings M3 (security) and L7: 10 000 change lines from one server are
    // one report; a single report from another account still makes it sync.
    let host = WatchHost::new(vec![candidate(1), {
        let mut two = candidate(2);
        two.group = "bob".into();
        two
    }]);
    let mut config = hourly();
    config.max_parallel = 2;
    config.max_watchers = 2;
    let sync = spawn(&host, config);
    tokio::time::sleep(10 * SEC).await;
    assert_eq!(host.running.load(Ordering::SeqCst), 2);
    assert_eq!((host.syncs_of(1), host.syncs_of(2)), (1, 1));
    tokio::time::sleep(WATCH_MIN_GAP).await;
    for _ in 0..10_000 {
        host.report(1);
    }
    host.report(2);
    tokio::time::sleep(WATCH_MIN_GAP).await;
    assert_eq!((host.syncs_of(1), host.syncs_of(2)), (2, 2));
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn many_refresh_requests_at_once_read_the_candidates_once() {
    // Finding L5: sign-outs in a burst are one read of the candidates.
    let host = WatchHost::new(vec![candidate(1)]);
    let sync = spawn(&host, hourly());
    tokio::time::sleep(10 * SEC).await;
    let before = host.reads.load(Ordering::SeqCst);
    let manual = sync.manual_syncs();
    for _ in 0..1000 {
        manual.refresh();
    }
    tokio::time::sleep(SEC).await;
    assert_eq!(host.reads.load(Ordering::SeqCst), before + 1);
    // A later one is read again.
    manual.refresh();
    tokio::time::sleep(SEC).await;
    assert_eq!(host.reads.load(Ordering::SeqCst), before + 2);
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_watcher_starts_only_after_a_sync_with_its_credential_worked() {
    // Finding L4: a new password is not tried by the watcher before a sync
    // worked with it.
    let host = WatchHost::new(vec![candidate(1)]);
    let sync = spawn(&host, hourly());
    tokio::time::sleep(10 * SEC).await;
    assert_eq!(host.watches(), 1);
    host.accounts.lock().unwrap()[0].credential = 2;
    tokio::time::sleep(crate::background::REFRESH + 10 * SEC).await;
    // Stopped for the new credential, not started again with it yet.
    assert_eq!(host.stopped.load(Ordering::SeqCst), 1);
    assert_eq!(host.watches(), 1);
    // A pressed sync works with it: watched again.
    sync.manual_syncs().synced(1);
    tokio::time::sleep(SEC).await;
    assert_eq!(host.watches(), 2);
    sync.stop().await;
}
