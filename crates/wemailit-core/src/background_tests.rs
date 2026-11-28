//! Background sync scheduling with a fake clock: [`Schedule`] is given every
//! time it uses, and the loop runs on Tokio's paused clock, so nothing here
//! sleeps for real.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use super::*;

const MIN: Duration = Duration::from_mins(1);
const NONE: Vec<u32> = Vec::new();

fn candidate(key: u32, group: &str) -> Candidate<u32> {
    Candidate {
        key,
        group: group.to_owned(),
        ready: true,
        credential: 1,
        interval: None,
    }
}

/// [`candidate`] with its own interval (the person's choice).
fn every(key: u32, group: &str, interval: Duration) -> Candidate<u32> {
    Candidate {
        interval: Some(interval),
        ..candidate(key, group)
    }
}

fn schedule(config: BackgroundSyncConfig) -> Schedule<u32> {
    Schedule::new(config, 7)
}

/// `at` lies within `base` ± `percent` % after `from`.
fn within(at: Instant, from: Instant, base: Duration, percent: u32) -> bool {
    let wait = at - from;
    let span = base * percent / 100;
    wait >= base.saturating_sub(span) && wait <= base + span
}

#[test]
fn the_defaults_are_five_minutes_with_ten_percent_jitter_and_an_hour_cap() {
    let c = BackgroundSyncConfig::default();
    assert_eq!(c.interval, Duration::from_secs(300));
    assert_eq!(c.jitter_percent, 10);
    assert_eq!(c.max_backoff, Duration::from_secs(3600));
    assert_eq!(c.busy_retry, MIN);
    assert_eq!(c.first_spread, c.interval);
    assert_eq!(c.max_parallel, 1);
    assert_eq!(c.validate(), Ok(()));
    // A long interval raises the cap with it.
    assert_eq!(
        BackgroundSyncConfig::every(Duration::from_hours(2)).max_backoff,
        Duration::from_hours(2)
    );
}

#[test]
fn invalid_numbers_are_named() {
    let ok = BackgroundSyncConfig::default();
    let bad = |f: fn(&mut BackgroundSyncConfig)| {
        let mut c = ok.clone();
        f(&mut c);
        c.validate().unwrap_err()
    };
    assert_eq!(bad(|c| c.interval = Duration::ZERO), "interval");
    assert_eq!(bad(|c| c.jitter_percent = 51), "jitter_percent");
    assert_eq!(bad(|c| c.busy_retry = Duration::ZERO), "busy_retry");
    assert_eq!(bad(|c| c.max_backoff = MIN), "max_backoff");
    assert_eq!(bad(|c| c.refresh = Duration::ZERO), "refresh");
    assert_eq!(bad(|c| c.max_parallel = 0), "max_parallel");
}

#[test]
fn first_syncs_are_spread_over_the_first_interval() {
    let mut s = schedule(BackgroundSyncConfig::default());
    let t0 = Instant::now();
    s.update(t0, (0..50).map(|k| candidate(k, &format!("g{k}"))));
    assert_eq!(s.len(), 50);
    let dues: Vec<Instant> = (0..50).map(|k| s.state(&k).unwrap().due).collect();
    assert!(dues.iter().all(|d| *d >= t0 && *d < t0 + 5 * MIN));
    // Not all at once: spread over more than half of the interval.
    let first = *dues.iter().min().unwrap();
    let last = *dues.iter().max().unwrap();
    assert!(
        last - first > 150 * Duration::from_secs(1),
        "{:?}",
        last - first
    );
    // A delay before the first sync is kept.
    let mut config = BackgroundSyncConfig::every(5 * MIN);
    config.first_delay = Duration::from_secs(10);
    config.first_spread = Duration::from_secs(20);
    let mut s = schedule(config);
    s.update(t0, (0..20).map(|k| candidate(k, "one")));
    for k in 0..20 {
        let due = s.state(&k).unwrap().due;
        assert!(due >= t0 + Duration::from_secs(10) && due < t0 + Duration::from_secs(30));
    }
    // Nothing is due before its time.
    assert_eq!(s.take_due(t0 + Duration::from_secs(9)), NONE);
}

#[test]
fn a_success_is_due_again_after_the_interval_within_the_jitter() {
    let mut s = schedule(BackgroundSyncConfig::default());
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    let start = s.state(&1).unwrap().due;
    assert_eq!(s.take_due(start), vec![1]);
    assert!(s.state(&1).unwrap().running);
    assert_eq!(s.take_due(start + 10 * MIN), NONE, "never twice at once");
    let mut dues = Vec::new();
    let mut now = start;
    for _ in 0..40 {
        s.finish(&1, now, Attempt::Synced);
        let due = s.state(&1).unwrap().due;
        assert!(within(due, now, 5 * MIN, 10), "{:?}", due - now);
        dues.push(due - now);
        now = due;
        assert_eq!(s.take_due(now), vec![1]);
    }
    // The jitter really varies the waits.
    dues.sort();
    dues.dedup();
    assert!(dues.len() > 30, "{dues:?}");
}

#[test]
fn failures_back_off_exponentially_up_to_the_cap_and_a_success_resets() {
    let mut s = schedule(BackgroundSyncConfig::default());
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    let mut now = s.state(&1).unwrap().due;
    let expected = [5, 10, 20, 40, 60, 60, 60];
    for (n, minutes) in expected.into_iter().enumerate() {
        assert_eq!(s.take_due(now), vec![1]);
        s.finish(&1, now, Attempt::Failed);
        let state = s.state(&1).unwrap();
        assert_eq!(state.failures, u32::try_from(n).unwrap() + 1);
        let base = MIN * minutes;
        if minutes == 60 {
            // Never more than the cap, jitter included.
            assert!(state.due - now <= base && state.due - now >= base * 9 / 10);
        } else {
            assert!(
                within(state.due, now, base, 10),
                "{n}: {:?}",
                state.due - now
            );
        }
        // Not before its time.
        assert_eq!(s.take_due(state.due - Duration::from_secs(1)), NONE);
        now = state.due;
    }
    assert_eq!(s.take_due(now), vec![1]);
    s.finish(&1, now, Attempt::Synced);
    let state = s.state(&1).unwrap();
    assert_eq!(state.failures, 0);
    assert!(within(state.due, now, 5 * MIN, 10));
    // The next failure starts from the beginning again.
    now = state.due;
    s.take_due(now);
    s.finish(&1, now, Attempt::Failed);
    assert!(within(s.state(&1).unwrap().due, now, 5 * MIN, 10));
}

#[test]
fn an_account_that_syncs_again_brings_its_groups_backed_off_accounts_forward() {
    let config = BackgroundSyncConfig {
        max_parallel: 4,
        ..BackgroundSyncConfig::default()
    };
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(
        t0,
        [
            candidate(1, "a"),
            candidate(2, "a"),
            candidate(3, "a"),
            candidate(4, "b"),
        ],
    );
    // Offline for a long time: everything backs off to the hour.
    let now = t0 + 10 * MIN;
    for _ in 0..5 {
        for k in 1..=4 {
            s.finish(&k, now, Attempt::Failed);
        }
    }
    s.finish(&3, now, Attempt::PasswordRefused);
    assert!(s.state(&3).unwrap().parked);
    let later = now + 10 * MIN;
    // The connection is back: account 1 syncs.
    s.finish(&1, later, Attempt::Synced);
    let two = s.state(&2).unwrap();
    assert!(within(two.due, later, MIN, 10), "{:?}", two.due - later);
    assert_eq!(two.failures, 5, "its failures are kept");
    // A parked account and another group's account keep their wait.
    assert!(s.state(&3).unwrap().due - later > 30 * MIN);
    assert!(s.state(&4).unwrap().due - later > 30 * MIN);
    // A success of an account that had not failed brings nothing forward
    // (account 2's own server may be down).
    let again = later + 2 * MIN;
    s.finish(&2, again, Attempt::Failed);
    let due = s.state(&2).unwrap().due;
    assert!(due - again > 30 * MIN);
    s.finish(&1, again, Attempt::Synced);
    assert_eq!(s.state(&2).unwrap().due, due);
}

#[test]
fn busy_and_skipped_attempts_are_not_failures() {
    let mut s = schedule(BackgroundSyncConfig::default());
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    let now = s.state(&1).unwrap().due;
    s.take_due(now);
    s.finish(&1, now, Attempt::Failed);
    let now = s.state(&1).unwrap().due;
    s.take_due(now);
    s.finish(&1, now, Attempt::Busy);
    let state = s.state(&1).unwrap();
    assert_eq!(state.failures, 1, "busy keeps the count");
    assert!(within(state.due, now, MIN, 10));
    let now = state.due;
    s.take_due(now);
    s.finish(&1, now, Attempt::Skipped);
    let state = s.state(&1).unwrap();
    assert_eq!(state.failures, 1);
    assert!(within(state.due, now, 5 * MIN, 10));
}

#[test]
fn a_refused_password_is_not_retried_until_it_changes() {
    let mut s = schedule(BackgroundSyncConfig {
        max_parallel: 2,
        ..BackgroundSyncConfig::default()
    });
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a"), candidate(2, "b")]);
    let now = t0 + 5 * MIN;
    assert_eq!(s.take_due(now).len(), 2);
    s.finish(&1, now, Attempt::PasswordRefused);
    s.finish(&2, now, Attempt::Synced);
    assert!(s.state(&1).unwrap().parked);
    // Days later, and after refreshes with the same password: still parked.
    let later = now + Duration::from_hours(72);
    s.update(later, [candidate(1, "a"), candidate(2, "b")]);
    assert_eq!(s.take_due(later), vec![2]);
    s.finish(&2, later, Attempt::Synced);
    assert!(s.state(&1).unwrap().parked);
    assert_ne!(s.next_wake(), Some(s.state(&1).unwrap().due));
    // The password changes: due at once, failures reset.
    let mut changed = candidate(1, "a");
    changed.credential = 2;
    s.update(later, [changed, candidate(2, "b")]);
    let state = s.state(&1).unwrap();
    assert!(!state.parked);
    assert_eq!(state.failures, 0);
    assert_eq!(state.due, later);
    assert_eq!(s.take_due(later), vec![1]);
}

#[test]
fn accounts_that_are_not_ready_are_skipped_until_they_are() {
    let mut s = schedule(BackgroundSyncConfig::default());
    let t0 = Instant::now();
    let mut waiting = candidate(1, "a");
    waiting.ready = false;
    s.update(t0, [waiting.clone()]);
    let late = t0 + Duration::from_secs(3600);
    assert_eq!(s.take_due(late), NONE);
    assert_eq!(s.next_wake(), None, "nothing to wake for");
    s.update(late, [candidate(1, "a")]);
    assert_eq!(s.take_due(late), vec![1], "due as soon as it is ready");
}

#[test]
fn one_sync_per_group_and_at_most_max_parallel() {
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.max_parallel = 2;
    config.first_spread = Duration::ZERO;
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(
        t0,
        [
            candidate(1, "ada"),
            candidate(2, "ada"),
            candidate(3, "bea"),
            candidate(4, "carl"),
        ],
    );
    let first = s.take_due(t0);
    assert_eq!(first.len(), 2);
    assert_eq!(s.running(), 2);
    assert!(!(first.contains(&1) && first.contains(&2)), "{first:?}");
    // Both slots taken: nothing to wake for until one finishes.
    assert_eq!(s.next_wake(), None);
    assert_eq!(s.take_due(t0), NONE);
    for k in &first {
        s.finish(k, t0, Attempt::Synced);
    }
    // Which two ran first depends on the map's order (all are due at once):
    // the second round takes the other accounts, two at most, never both of
    // Ada's at once (if 3 and 4 ran first, only one of 1 and 2 can run now).
    let second = s.take_due(t0);
    let both_of_ada = second.contains(&1) && second.contains(&2);
    assert!(!both_of_ada, "{second:?}");
    let expected = if first.contains(&1) || first.contains(&2) {
        2
    } else {
        1
    };
    assert_eq!(second.len(), expected, "{first:?} then {second:?}");
    assert!(second.iter().all(|k| !first.contains(k)));
    // A due account whose group is busy does not make the loop spin.
    let mut s = schedule(BackgroundSyncConfig {
        max_parallel: 4,
        first_spread: Duration::ZERO,
        ..BackgroundSyncConfig::default()
    });
    s.update(t0, [candidate(1, "ada"), candidate(2, "ada")]);
    assert_eq!(s.take_due(t0).len(), 1);
    assert_eq!(s.next_wake(), None);
}

#[test]
fn accounts_that_leave_are_kept_for_the_longest_wait_then_forgotten() {
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    assert_eq!(s.take_due(t0), vec![1]);
    // Missing from one list while it runs: kept, its slot held until it ends.
    s.update(t0, [candidate(2, "b")]);
    assert_eq!(s.len(), 2);
    assert!(s.state(&1).unwrap().absent);
    assert_eq!(s.take_due(t0), NONE);
    s.finish(&1, t0, Attempt::Failed);
    assert_eq!(s.take_due(t0), vec![2]);
    s.finish(&2, t0, Attempt::Synced);
    // Never synced while missing, even when due.
    let later = t0 + 30 * MIN;
    s.update(later, [candidate(2, "b")]);
    assert_eq!(s.take_due(later), vec![2]);
    s.finish(&2, later, Attempt::Synced);
    // Back before the longest wait: its backoff was kept.
    s.update(later, [candidate(1, "a"), candidate(2, "b")]);
    let state = s.state(&1).unwrap();
    assert!(!state.absent);
    assert_eq!(state.failures, 1);
    // Missing for the longest wait (an hour): forgotten.
    s.update(later, [candidate(2, "b")]);
    s.update(later + 59 * MIN, [candidate(2, "b")]);
    assert!(s.state(&1).is_some());
    s.update(later + 60 * MIN, [candidate(2, "b")]);
    assert!(s.state(&1).is_none());
    // Seen again later: a new first sync.
    s.update(later + 61 * MIN, [candidate(1, "a"), candidate(2, "b")]);
    assert_eq!(s.state(&1).unwrap().failures, 0);
}

#[test]
fn a_parked_account_stays_parked_through_a_missing_list() {
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    s.take_due(t0);
    s.finish(&1, t0, Attempt::PasswordRefused);
    s.update(t0 + MIN, Vec::new());
    s.update(t0 + 2 * MIN, [candidate(1, "a")]);
    assert!(s.state(&1).unwrap().parked);
    assert_eq!(s.take_due(t0 + 3 * MIN), NONE);
}

#[test]
fn a_refusal_parks_the_credential_the_sync_started_with() {
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    assert_eq!(s.take_due(t0), vec![1]);
    // A new password is stored while the sync with the old one runs.
    let mut changed = candidate(1, "a");
    changed.credential = 2;
    s.update(t0, [changed.clone()]);
    s.finish(&1, t0, Attempt::PasswordRefused);
    // The old one was refused: parked with it, so the new one unparks it at
    // the next refresh.
    assert!(s.state(&1).unwrap().parked);
    s.update(t0 + MIN, [changed]);
    let state = s.state(&1).unwrap();
    assert!(!state.parked);
    assert_eq!(state.due, t0 + MIN);
}

#[test]
fn a_parked_account_that_turns_ready_again_is_unparked() {
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    s.take_due(t0);
    s.finish(&1, t0, Attempt::PasswordRefused);
    // The host shows it not ready (Password Needed), same credential.
    let mut needed = candidate(1, "a");
    needed.ready = false;
    s.update(t0 + MIN, [needed]);
    assert!(s.state(&1).unwrap().parked);
    // Then ready again (a Sync the person pressed worked): unparked, due.
    s.update(t0 + 2 * MIN, [candidate(1, "a")]);
    let state = s.state(&1).unwrap();
    assert!(!state.parked);
    assert_eq!(state.failures, 0);
    assert_eq!(s.take_due(t0 + 2 * MIN), vec![1]);
}

#[test]
fn a_credential_change_during_backoff_keeps_the_backoff() {
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    s.take_due(t0);
    s.finish(&1, t0, Attempt::Failed);
    s.take_due(s.state(&1).unwrap().due);
    let now = s.state(&1).unwrap().due;
    s.finish(&1, now, Attempt::Failed);
    let before = s.state(&1).unwrap();
    assert_eq!(before.failures, 2);
    // Not parked: a new password neither resets the failures nor makes it
    // due at once (only a parked account is brought back by a new password).
    let mut changed = candidate(1, "a");
    changed.credential = 9;
    s.update(now + MIN, [changed]);
    let after = s.state(&1).unwrap();
    assert_eq!(after.failures, 2);
    assert_eq!(after.due, before.due);
    assert!(!after.parked);
}

#[test]
fn a_pressed_sync_that_worked_resets_backoff_unparks_and_pushes_the_next() {
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a"), candidate(2, "b")]);
    s.take_due(t0);
    s.finish(&1, t0, Attempt::Failed);
    s.finish(&2, t0, Attempt::PasswordRefused);
    s.update(t0, [candidate(1, "a"), candidate(2, "b")]);
    let pressed = t0 + 2 * MIN;
    s.manual_synced(&1, pressed);
    s.manual_synced(&2, pressed);
    s.manual_synced(&3, pressed); // unknown: nothing
    for key in [1, 2] {
        let state = s.state(&key).unwrap();
        assert_eq!(state.failures, 0);
        assert!(!state.parked);
        assert!(within(state.due, pressed, 5 * MIN, 10), "{key}");
    }
    // Not right after the pressed sync.
    assert_eq!(s.take_due(pressed + MIN), NONE);
}

/// A host whose syncs are counted and answered from a script.
struct FakeHost {
    accounts: Mutex<Vec<Candidate<u32>>>,
    answers: Mutex<HashMap<u32, Attempt>>,
    syncs: Mutex<Vec<(u32, Instant)>>,
    running: AtomicUsize,
    most_running: AtomicUsize,
    /// Candidates cannot be read.
    unavailable: std::sync::atomic::AtomicBool,
    /// How long one sync takes (paused time).
    takes: Duration,
}

impl FakeHost {
    fn new(accounts: Vec<Candidate<u32>>, takes: Duration) -> Arc<Self> {
        Arc::new(Self {
            accounts: Mutex::new(accounts),
            answers: Mutex::new(HashMap::new()),
            syncs: Mutex::new(Vec::new()),
            running: AtomicUsize::new(0),
            most_running: AtomicUsize::new(0),
            unavailable: std::sync::atomic::AtomicBool::new(false),
            takes,
        })
    }

    fn count(&self, key: u32) -> usize {
        self.syncs
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| *k == key)
            .count()
    }
}

impl BackgroundHost for FakeHost {
    type Key = u32;

    fn candidates(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<Candidate<u32>>, CandidatesUnavailable>> + Send
    {
        std::future::ready(if self.unavailable.load(Ordering::SeqCst) {
            Err(CandidatesUnavailable)
        } else {
            Ok(self.accounts.lock().unwrap().clone())
        })
    }

    async fn sync(&self, key: u32) -> Attempt {
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_running.fetch_max(now, Ordering::SeqCst);
        self.syncs.lock().unwrap().push((key, Instant::now()));
        tokio::time::sleep(self.takes).await;
        self.running.fetch_sub(1, Ordering::SeqCst);
        self.answers
            .lock()
            .unwrap()
            .get(&key)
            .copied()
            .unwrap_or(Attempt::Synced)
    }
}

#[tokio::test(start_paused = true)]
async fn the_loop_syncs_every_interval_parks_refusals_and_stops_cleanly() {
    let host = FakeHost::new(
        vec![
            candidate(1, "ada"),
            candidate(2, "ada"),
            candidate(3, "bea"),
        ],
        Duration::from_secs(20),
    );
    host.answers
        .lock()
        .unwrap()
        .insert(3, Attempt::PasswordRefused);
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.max_parallel = 4;
    let sync =
        BackgroundSync::spawn_seeded(host.clone(), config, 11, &tokio::runtime::Handle::current());
    // One virtual hour.
    tokio::time::sleep(Duration::from_secs(3600)).await;
    // About twelve syncs each in an hour of five-minute intervals.
    for key in [1, 2] {
        let n = host.count(key);
        assert!((10..=13).contains(&n), "{key}: {n}");
    }
    assert_eq!(host.count(3), 1, "a refused password is tried once");
    // One per group: Ada's two accounts never ran together.
    let ada: Vec<Instant> = host
        .syncs
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| *k != 3)
        .map(|(_, at)| *at)
        .collect();
    let mut sorted = ada.clone();
    sorted.sort();
    assert!(sorted
        .windows(2)
        .all(|w| w[1] - w[0] >= Duration::from_secs(20)));
    // The password changes: it is synced again at the next refresh.
    host.answers.lock().unwrap().remove(&3);
    host.accounts.lock().unwrap()[2].credential = 2;
    tokio::time::sleep(REFRESH + Duration::from_secs(30)).await;
    assert_eq!(host.count(3), 2);

    // Stopping ends a sync that is running.
    let before = host.syncs.lock().unwrap().len();
    loop {
        if host.running.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    sync.stop().await;
    assert_eq!(host.running.load(Ordering::SeqCst), 1, "dropped mid-sync");
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert!(host.syncs.lock().unwrap().len() <= before + 2);
    let after = host.syncs.lock().unwrap().len();
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(
        host.syncs.lock().unwrap().len(),
        after,
        "nothing after stop"
    );
}

#[tokio::test(start_paused = true)]
async fn the_loop_respects_max_parallel_and_new_accounts_join_at_a_refresh() {
    let host = FakeHost::new(
        (0..6).map(|k| candidate(k, &format!("g{k}"))).collect(),
        Duration::from_secs(90),
    );
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.max_parallel = 2;
    config.first_spread = Duration::ZERO;
    let sync =
        BackgroundSync::spawn_seeded(host.clone(), config, 3, &tokio::runtime::Handle::current());
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(host.most_running.load(Ordering::SeqCst), 2);
    assert!((0..6).all(|k| host.count(k) >= 1));
    host.accounts.lock().unwrap().push(candidate(9, "g9"));
    tokio::time::sleep(REFRESH * 2 + Duration::from_secs(200)).await;
    assert!(host.count(9) >= 1);
    sync.stop().await;
    assert!(host.running.load(Ordering::SeqCst) <= 2);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_ends_the_loop() {
    let host = FakeHost::new(vec![candidate(1, "a")], Duration::from_secs(1));
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let sync =
        BackgroundSync::spawn_seeded(host.clone(), config, 5, &tokio::runtime::Handle::current());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(host.count(1), 1);
    assert!(!sync.is_finished());
    drop(sync);
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(host.count(1), 1);
}

#[tokio::test(start_paused = true)]
async fn the_loop_keeps_its_schedule_when_candidates_cannot_be_read() {
    let host = FakeHost::new(vec![candidate(1, "a")], Duration::from_secs(1));
    host.answers
        .lock()
        .unwrap()
        .insert(1, Attempt::PasswordRefused);
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let sync =
        BackgroundSync::spawn_seeded(host.clone(), config, 5, &tokio::runtime::Handle::current());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(host.count(1), 1);
    // The list cannot be read for a while, then can again: still parked.
    host.unavailable.store(true, Ordering::SeqCst);
    tokio::time::sleep(REFRESH * 3).await;
    host.unavailable.store(false, Ordering::SeqCst);
    tokio::time::sleep(REFRESH * 3).await;
    assert_eq!(host.count(1), 1, "the refusal was not forgotten");
    sync.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_pressed_sync_reported_to_the_loop_pushes_the_next_one() {
    let host = FakeHost::new(vec![candidate(1, "a")], Duration::from_secs(1));
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.first_spread = Duration::ZERO;
    let sync =
        BackgroundSync::spawn_seeded(host.clone(), config, 5, &tokio::runtime::Handle::current());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(host.count(1), 1);
    // A pressed sync four minutes later: the next background one comes about
    // five minutes after it, not one minute.
    tokio::time::sleep(4 * MIN).await;
    sync.manual_syncs().synced(1);
    tokio::time::sleep(3 * MIN).await;
    assert_eq!(host.count(1), 1);
    tokio::time::sleep(3 * MIN).await;
    assert_eq!(host.count(1), 2);
    let manual = sync.manual_syncs();
    sync.stop().await;
    assert!(manual.is_closed());
    manual.synced(1); // a no-op once stopped
}

#[allow(clippy::unnecessary_wraps)] // a sync result that worked
fn report() -> SyncResult {
    Ok(AccountSyncReport {
        account_id: AccountId(1),
        folders: Vec::new(),
        failed: Vec::new(),
        deferred: Vec::new(),
        removed_folders: 0,
    })
}

fn busy() -> SyncResult {
    Err(gave_way_error())
}

#[tokio::test]
async fn a_press_of_the_same_account_joins_the_background_sync() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let background = slots.begin_background(&ada, AccountId(1)).unwrap();
    assert!(slots.begin_background(&ada, AccountId(2)).is_none());
    let press = tokio::spawn({
        let slots = slots.clone();
        let ada = ada.clone();
        async move {
            slots
                .sync_pressed(&ada, Some(AccountId(1)), |_slot| async { "ran" })
                .await
        }
    });
    while slots.joined(&ada) == 0 {
        tokio::task::yield_now().await;
    }
    assert_eq!(background.finish(report()), Attempt::Synced);
    match press.await.unwrap().unwrap() {
        PressedSync::Joined(r) => assert!(r.is_ok()),
        PressedSync::Ran(_) => panic!("ran"),
    }
    assert!(!slots.is_running(&ada));
}

/// The contacts sync after a background mail sync takes the slot again: a
/// press, even of the same account, makes it give way instead of joining
/// it, so a pressed Sync never waits for contacts.
#[tokio::test]
async fn work_after_the_mail_sync_gives_way_to_every_press() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    for target in [Some(AccountId(1)), Some(AccountId(2)), None] {
        let after = slots.begin_background_after(&ada, AccountId(1)).unwrap();
        assert!(slots.begin_background(&ada, AccountId(1)).is_none());
        let press = tokio::spawn({
            let slots = slots.clone();
            let ada = ada.clone();
            async move {
                slots
                    .sync_pressed(&ada, target, |_slot| async { "ran" })
                    .await
            }
        });
        let out = after.until_give_way(std::future::pending::<()>()).await;
        assert_eq!(out, None, "{target:?}");
        assert_eq!(slots.joined(&ada), 0);
        drop(after);
        match press.await.unwrap().unwrap() {
            PressedSync::Ran(r) => assert_eq!(r, "ran"),
            PressedSync::Joined(_) => panic!("joined contacts work"),
        }
        assert!(!slots.is_running(&ada));
    }
}

#[tokio::test]
async fn a_press_of_another_account_or_a_folder_makes_the_background_sync_give_way() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    for target in [Some(AccountId(2)), None] {
        let background = slots.begin_background(&ada, AccountId(1)).unwrap();
        let press = tokio::spawn({
            let slots = slots.clone();
            let ada = ada.clone();
            async move {
                slots
                    .sync_pressed(&ada, target, |_slot| async { "ran" })
                    .await
            }
        });
        // The background sync's work ends as soon as the press asks.
        let out = background
            .until_give_way(std::future::pending::<()>())
            .await;
        assert_eq!(out, None);
        assert_eq!(background.finish(busy()), Attempt::Busy);
        match press.await.unwrap().unwrap() {
            PressedSync::Ran(r) => assert_eq!(r, "ran"),
            PressedSync::Joined(_) => panic!("joined"),
        }
    }
    // Another group is not touched.
    let bea = "bea".to_owned();
    let background = slots.begin_background(&bea, AccountId(5)).unwrap();
    let out = slots.sync_pressed(&ada, None, |_slot| async { 1 }).await;
    assert!(matches!(out, Ok(PressedSync::Ran(1))));
    assert_eq!(
        background.until_give_way(async { 7 }).await,
        Some(7),
        "not asked to give way"
    );
}

#[tokio::test]
async fn a_joined_sync_that_gave_way_runs_the_press_itself() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let background = slots.begin_background(&ada, AccountId(1)).unwrap();
    let press = tokio::spawn({
        let slots = slots.clone();
        let ada = ada.clone();
        async move {
            slots
                .sync_pressed(&ada, Some(AccountId(1)), |slot| async move {
                    drop(slot);
                    "ran"
                })
                .await
        }
    });
    while slots.joined(&ada) == 0 {
        tokio::task::yield_now().await;
    }
    // It gave way to a mail action (busy): the press takes the slot and runs.
    assert_eq!(background.finish(busy()), Attempt::Busy);
    assert!(matches!(press.await.unwrap(), Ok(PressedSync::Ran("ran"))));
    // A stopped one (dropped without a result) the same.
    let background = slots.begin_background(&ada, AccountId(1)).unwrap();
    let press = tokio::spawn({
        let slots = slots.clone();
        let ada = ada.clone();
        async move {
            slots
                .sync_pressed(&ada, Some(AccountId(1)), |_slot| async { "ran" })
                .await
        }
    });
    while slots.joined(&ada) == 0 {
        tokio::task::yield_now().await;
    }
    drop(background);
    assert!(matches!(press.await.unwrap(), Ok(PressedSync::Ran("ran"))));
}

#[tokio::test]
async fn presses_take_turns_and_only_the_same_account_is_told_one_runs() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let Ok(Pressed::Run(slot)) = slots.press(&ada, Some(AccountId(1)), GIVE_WAY_WAIT).await else {
        panic!("not free");
    };
    assert!(slots.begin_background(&ada, AccountId(2)).is_none());
    // The same account again: a sync of it runs.
    assert!(matches!(
        slots.press(&ada, Some(AccountId(1)), GIVE_WAY_WAIT).await,
        Err(SyncRunning)
    ));
    assert_eq!(slots.waiting_presses(&ada), 0);
    // Another account and a folder wait their turn (not bounded by
    // GIVE_WAY_WAIT), and no background sync starts while they wait.
    let press = |account: Option<AccountId>, out: u32| {
        let slots = slots.clone();
        let ada = ada.clone();
        tokio::spawn(async move {
            slots
                .sync_pressed(&ada, account, |_slot| async move { out })
                .await
        })
    };
    let other = press(Some(AccountId(2)), 2);
    let folder = press(None, 3);
    while slots.waiting_presses(&ada) < 2 {
        tokio::task::yield_now().await;
    }
    assert!(slots.begin_background(&ada, AccountId(3)).is_none());
    drop(slot);
    assert!(matches!(other.await.unwrap(), Ok(PressedSync::Ran(2))));
    assert!(matches!(folder.await.unwrap(), Ok(PressedSync::Ran(3))));
    assert_eq!(slots.waiting_presses(&ada), 0);
    assert!(!slots.is_running(&ada));
    assert!(slots.begin_background(&ada, AccountId(3)).is_some());
}

/// A Sync of account 1 joined a background sync of it; a Sync of account 2
/// makes that background sync give way. Whichever of the two takes the freed
/// slot first runs, the other waits its turn: both run, neither is told a
/// sync is running.
#[tokio::test]
async fn a_joined_press_and_a_press_of_another_account_are_both_served() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let ran = Arc::new(Mutex::new(Vec::new()));
    let background = slots.begin_background(&ada, AccountId(1)).unwrap();
    let press = |account: i64| {
        let slots = slots.clone();
        let ada = ada.clone();
        let ran = ran.clone();
        tokio::spawn(async move {
            slots
                .sync_pressed(&ada, Some(AccountId(account)), |slot| async move {
                    tokio::task::yield_now().await;
                    ran.lock().unwrap().push(account);
                    drop(slot);
                })
                .await
        })
    };
    let a = press(1);
    while slots.joined(&ada) == 0 {
        tokio::task::yield_now().await;
    }
    let b = press(2);
    // B asks the background sync to give way; it does.
    assert_eq!(
        background
            .until_give_way(std::future::pending::<()>())
            .await,
        None
    );
    assert_eq!(background.finish(busy()), Attempt::Busy);
    assert!(matches!(a.await.unwrap(), Ok(PressedSync::Ran(()))));
    assert!(matches!(b.await.unwrap(), Ok(PressedSync::Ran(()))));
    let mut ran = ran.lock().unwrap().clone();
    ran.sort_unstable();
    assert_eq!(ran, vec![1, 2]);
    assert!(!slots.is_running(&ada));
}

/// A press whose joined background syncs keep ending without a result
/// (another one of the account starting each time before the press is back)
/// stops after `MAX_JOINS` joins.
#[tokio::test]
async fn a_press_joins_at_most_max_joins_background_syncs() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let mut background = slots.begin_background(&ada, AccountId(1));
    let press = tokio::spawn({
        let slots = slots.clone();
        let ada = ada.clone();
        async move {
            slots
                .sync_pressed(&ada, Some(AccountId(1)), |_slot| async { "ran" })
                .await
        }
    });
    for n in 1..=MAX_JOINS {
        while slots.joined(&ada) == 0 {
            tokio::task::yield_now().await;
        }
        let ended = background.take().expect("a background sync runs");
        assert_eq!(ended.finish(busy()), Attempt::Busy);
        if n < MAX_JOINS {
            // Started before the press runs again (this task has not yielded).
            background = slots.begin_background(&ada, AccountId(1));
            assert!(background.is_some(), "join {n}");
        }
    }
    assert!(matches!(press.await.unwrap(), Err(SyncRunning)));
    assert!(!slots.is_running(&ada));
}

#[tokio::test(start_paused = true)]
async fn a_press_waits_a_bounded_time_for_a_background_sync_that_does_not_give_way() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let _stuck = slots.begin_background(&ada, AccountId(1)).unwrap();
    let started = Instant::now();
    let out = slots.press(&ada, None, GIVE_WAY_WAIT).await;
    assert!(matches!(out, Err(SyncRunning)));
    assert_eq!(Instant::now() - started, GIVE_WAY_WAIT);
}

/// At most `MAX_WAITING_PRESSES` presses wait per group: one more is told a
/// sync is running at once; another group is not affected.
#[tokio::test]
async fn at_most_max_waiting_presses_wait_for_a_group() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let Ok(Pressed::Run(slot)) = slots.press(&ada, Some(AccountId(1)), GIVE_WAY_WAIT).await else {
        panic!("not free");
    };
    let mut waiting = Vec::new();
    for n in 0..MAX_WAITING_PRESSES {
        let slots = slots.clone();
        let ada = ada.clone();
        let account = AccountId(i64::try_from(n).unwrap() + 2);
        waiting.push(tokio::spawn(async move {
            slots
                .sync_pressed(&ada, Some(account), |_slot| async { "ran" })
                .await
        }));
    }
    while slots.waiting_presses(&ada) < MAX_WAITING_PRESSES {
        tokio::task::yield_now().await;
    }
    assert!(matches!(
        slots.press(&ada, Some(AccountId(9)), GIVE_WAY_WAIT).await,
        Err(SyncRunning)
    ));
    // Another group is free.
    assert!(matches!(
        slots.press(&"bea".to_owned(), None, GIVE_WAY_WAIT).await,
        Ok(Pressed::Run(_))
    ));
    drop(slot);
    for press in waiting {
        assert!(matches!(press.await.unwrap(), Ok(PressedSync::Ran("ran"))));
    }
    assert_eq!(slots.waiting_presses(&ada), 0);
}

/// A press behind another pressed sync that does not end waits at most
/// `QUEUE_WAIT`.
#[tokio::test(start_paused = true)]
async fn a_press_waits_a_bounded_time_behind_another_press() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let Ok(Pressed::Run(_slot)) = slots.press(&ada, Some(AccountId(1)), GIVE_WAY_WAIT).await else {
        panic!("not free");
    };
    let started = Instant::now();
    let out = slots.press(&ada, Some(AccountId(2)), GIVE_WAY_WAIT).await;
    assert!(matches!(out, Err(SyncRunning)));
    assert_eq!(Instant::now() - started, QUEUE_WAIT);
    assert_eq!(slots.waiting_presses(&ada), 0);
}

#[tokio::test]
async fn stopping_a_groups_background_sync_ends_its_work() {
    let slots = SyncSlots::<String>::new();
    let ada = "ada".to_owned();
    let background = slots.begin_background(&ada, AccountId(1)).unwrap();
    slots.stop_background(&"bea".to_owned());
    slots.stop_background(&ada);
    assert_eq!(
        background
            .until_give_way(std::future::pending::<()>())
            .await,
        None
    );
}

#[test]
fn attempts_follow_the_sync_result() {
    let auth = |detail| {
        let mut e = MailError::from_internal(&Error::AuthenticationFailed("no".into()), false);
        e.auth = detail;
        Err(e)
    };
    assert_eq!(Attempt::of(&report()), Attempt::Synced);
    assert_eq!(Attempt::of(&busy()), Attempt::Busy);
    assert_eq!(Attempt::of(&auth(None)), Attempt::PasswordRefused);
    assert_eq!(
        Attempt::of(&auth(Some(AuthDetail::CredentialsRefused))),
        Attempt::PasswordRefused
    );
    assert_eq!(
        Attempt::of(&auth(Some(AuthDetail::NoSavedPassword))),
        Attempt::Skipped
    );
    let gone = Err(MailError::from_internal(
        &Error::NotFound {
            what: "account",
            id: 1,
        },
        false,
    ));
    assert_eq!(Attempt::of(&gone), Attempt::Skipped);
    let timeout = Err(MailError::from_internal(&Error::Timeout("slow"), false));
    assert_eq!(Attempt::of(&timeout), Attempt::Failed);
}

#[tokio::test]
async fn a_join_waits_for_the_result_and_gets_none_when_the_sync_stops() {
    let running = Joinable::<Result<u32, String>>::new();
    let early = running.join();
    let waiter = tokio::spawn(early.clone().wait());
    tokio::task::yield_now().await;
    assert!(!waiter.is_finished());
    running.finish(Ok(7));
    assert_eq!(waiter.await.unwrap(), Some(Ok(7)));
    // A clone made after the result still gets it.
    assert_eq!(early.clone().wait().await, Some(Ok(7)));

    let stopped = Joinable::<u32>::default();
    let join = stopped.join();
    drop(stopped);
    assert_eq!(join.wait().await, None);
}

// ---------------------------------------------------------------------------
// The person's choice and what a window shows
// ---------------------------------------------------------------------------

#[test]
fn the_choices_have_fixed_names_and_minutes() {
    let names: Vec<&str> = SyncChoice::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(names, ["every5", "every15", "every30", "manual"]);
    for c in SyncChoice::ALL {
        assert_eq!(SyncChoice::parse(c.as_str()), Some(c));
    }
    // Only the exact names: no case, spaces, numbers or other spellings.
    for bad in [
        "", "Every5", "every5 ", "5", "every10", "never", "MANUAL", "every_5",
    ] {
        assert_eq!(SyncChoice::parse(bad), None, "{bad:?}");
    }
    assert_eq!(SyncChoice::default(), SyncChoice::Every5);
    assert_eq!(SyncChoice::Every15.minutes(), Some(15));
    assert_eq!(SyncChoice::Manual.minutes(), None);
}

#[test]
fn a_choice_can_only_make_syncing_less_frequent_than_the_host() {
    let five = 5 * MIN;
    assert_eq!(SyncChoice::Every5.interval(five), Some(5 * MIN));
    assert_eq!(SyncChoice::Every30.interval(five), Some(30 * MIN));
    assert_eq!(SyncChoice::Manual.interval(five), None);
    // A server set to 20 minutes: 5 and 15 become 20, 30 stays 30.
    let twenty = 20 * MIN;
    assert_eq!(SyncChoice::Every5.interval(twenty), Some(twenty));
    assert_eq!(SyncChoice::Every15.interval(twenty), Some(twenty));
    assert_eq!(SyncChoice::Every30.interval(twenty), Some(30 * MIN));
    // A server set to 1 minute: the default follows it; the others keep
    // their own minutes.
    assert_eq!(SyncChoice::Every5.interval(MIN), Some(MIN));
    assert_eq!(SyncChoice::Every15.interval(MIN), Some(15 * MIN));
}

#[test]
fn only_choices_the_host_allows_are_offered_once_each() {
    let offered = |floor: Duration| -> Vec<(&str, Option<u64>)> {
        SyncChoice::offered(floor)
            .into_iter()
            .map(|(c, i)| (c.as_str(), i.map(|i| i.as_secs() / 60)))
            .collect()
    };
    assert_eq!(
        offered(5 * MIN),
        [
            ("every5", Some(5)),
            ("every15", Some(15)),
            ("every30", Some(30)),
            ("manual", None)
        ]
    );
    // More frequent than the server's 15 minutes is not offered.
    assert_eq!(
        offered(15 * MIN),
        [
            ("every15", Some(15)),
            ("every30", Some(30)),
            ("manual", None)
        ]
    );
    // A server between two choices: the most frequent choice syncs as often
    // as the server allows.
    assert_eq!(
        offered(10 * MIN),
        [
            ("every5", Some(10)),
            ("every15", Some(15)),
            ("every30", Some(30)),
            ("manual", None)
        ]
    );
    // A server more frequent than 5 minutes: the default follows it.
    assert_eq!(
        offered(MIN),
        [
            ("every5", Some(1)),
            ("every15", Some(15)),
            ("every30", Some(30)),
            ("manual", None)
        ]
    );
    assert_eq!(
        offered(2 * 60 * MIN),
        [("every30", Some(120)), ("manual", None)]
    );
    // What is shown for a stored choice: the offered one that syncs as often.
    assert_eq!(SyncChoice::Every5.shown(15 * MIN), SyncChoice::Every15);
    assert_eq!(SyncChoice::Every5.shown(2 * 60 * MIN), SyncChoice::Every30);
    assert_eq!(SyncChoice::Manual.shown(2 * 60 * MIN), SyncChoice::Manual);
    assert_eq!(SyncChoice::Every15.shown(5 * MIN), SyncChoice::Every15);
}

#[test]
fn an_account_with_a_longer_interval_waits_that_long() {
    let mut s = schedule(BackgroundSyncConfig::default());
    let t0 = Instant::now();
    s.update(t0, [every(1, "a", 15 * MIN)]);
    assert_eq!(s.interval(&1), Some(15 * MIN));
    // Shorter than the host's interval: the host's.
    let mut other = schedule(BackgroundSyncConfig::default());
    other.update(t0, [every(2, "b", MIN)]);
    assert_eq!(other.interval(&2), Some(5 * MIN));
    let start = s.state(&1).unwrap().due;
    assert_eq!(s.take_due(start), vec![1]);
    s.finish(&1, start, Attempt::Synced);
    assert!(within(s.state(&1).unwrap().due, start, 15 * MIN, 10));
    // Failures back off from its own interval, at most an hour.
    let now = s.state(&1).unwrap().due;
    assert_eq!(s.take_due(now), vec![1]);
    s.finish(&1, now, Attempt::Failed);
    assert!(within(s.state(&1).unwrap().due, now, 15 * MIN, 10));
    for _ in 0..6 {
        let now = s.state(&1).unwrap().due;
        assert_eq!(s.take_due(now), vec![1]);
        s.finish(&1, now, Attempt::Failed);
        assert!(s.state(&1).unwrap().due - now <= 60 * MIN);
    }
    // A Sync pressed: one of its own intervals later.
    s.manual_synced(&1, t0);
    assert!(within(s.state(&1).unwrap().due, t0, 15 * MIN, 10));
}

#[test]
fn a_changed_choice_is_planned_from_the_last_sync() {
    let config = BackgroundSyncConfig {
        jitter_percent: 0,
        ..BackgroundSyncConfig::default()
    };
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a")]);
    let start = s.state(&1).unwrap().due;
    assert_eq!(s.take_due(start), vec![1]);
    s.finish(&1, start, Attempt::Synced);
    assert_eq!(s.state(&1).unwrap().due, start + 5 * MIN);
    // Three minutes after the sync the person chooses every 15 minutes: the
    // next one comes 15 minutes after the last, not after the change.
    let changed = start + 3 * MIN;
    s.update(changed, [every(1, "a", 15 * MIN)]);
    assert_eq!(s.state(&1).unwrap().due, start + 15 * MIN);
    // Back to every 5 minutes eight minutes after it: due at once.
    let back = start + 8 * MIN;
    s.update(back, [candidate(1, "a")]);
    assert_eq!(s.state(&1).unwrap().due, back);
    assert_eq!(s.take_due(back), vec![1]);
}

#[test]
fn the_snapshot_says_what_runs_and_what_is_due() {
    let config = BackgroundSyncConfig {
        max_parallel: 2,
        ..BackgroundSyncConfig::default()
    };
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a"), candidate(2, "b")]);
    let snap = s.snapshot();
    assert_eq!(snap[&1].next, Some(s.state(&1).unwrap().due));
    assert!(!snap[&1].running);
    let due = s.state(&1).unwrap().due.max(s.state(&2).unwrap().due);
    assert_eq!(s.take_due(due).len(), 2);
    let snap = s.snapshot();
    assert!(snap[&1].running && snap[&2].running);
    assert_eq!(snap[&1].next, None, "no next time while it runs");
    // Parked after a refused password: not synced by itself, so no next time.
    s.finish(&2, due, Attempt::PasswordRefused);
    assert_eq!(
        s.snapshot()[&2],
        KeyStatus {
            running: false,
            next: None,
            failing: false,
            password_refused: true,
        }
    );

    let board = StatusBoard::new();
    board.publish(s.snapshot());
    assert!(board.summary(|_| true).running);
    s.finish(&1, due, Attempt::Synced);
    board.publish(s.snapshot());
    let next = s.state(&1).unwrap().due;
    assert_eq!(
        board.summary(|_| true),
        GroupStatus {
            running: false,
            next: Some(next)
        }
    );
    assert_eq!(board.summary(|k| *k == 2), GroupStatus::default());
    assert_eq!(board.get(&1).map(|k| k.next), Some(Some(next)));
}

#[tokio::test(start_paused = true)]
async fn the_loop_publishes_running_syncs_and_next_times_and_clears_them_when_stopped() {
    let host = FakeHost::new(
        vec![candidate(1, "ada"), every(2, "bea", 15 * MIN)],
        Duration::from_secs(20),
    );
    let mut config = BackgroundSyncConfig::every(DEFAULT_INTERVAL);
    config.max_parallel = 4;
    let sync =
        BackgroundSync::spawn_seeded(host.clone(), config, 5, &tokio::runtime::Handle::current());
    let board = sync.status();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(board.summary(|_| true).next.is_some());
    // While one syncs, the board says so.
    let mut seen_running = false;
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if board.get(&1).is_some_and(|k| k.running) {
            seen_running = true;
            break;
        }
    }
    assert!(seen_running);
    tokio::time::sleep(Duration::from_secs(25)).await;
    let after = board.get(&1).unwrap();
    assert!(!after.running);
    let next = after.next.unwrap();
    assert!(
        next > Instant::now() + 4 * MIN,
        "{:?}",
        next - Instant::now()
    );
    // Bea's account waits its own 15 minutes after its sync.
    tokio::time::sleep(6 * MIN).await;
    let last_two = host
        .syncs
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| *k == 2)
        .map(|(_, at)| *at)
        .max()
        .expect("Bea's account synced in the first interval");
    let next_two = board.get(&2).unwrap().next.unwrap();
    assert!(within(
        next_two,
        last_two + Duration::from_secs(20),
        15 * MIN,
        10
    ));
    sync.stop().await;
    assert_eq!(board.summary(|_| true), GroupStatus::default());
}

#[test]
fn the_snapshot_says_which_accounts_fail() {
    let config = BackgroundSyncConfig {
        max_parallel: 2,
        ..BackgroundSyncConfig::default()
    };
    let mut s = schedule(config);
    let t0 = Instant::now();
    s.update(t0, [candidate(1, "a"), candidate(2, "b")]);
    let due = s.state(&1).unwrap().due.max(s.state(&2).unwrap().due);
    assert_eq!(s.take_due(due).len(), 2);
    s.finish(&1, due, Attempt::Failed);
    s.finish(&2, due, Attempt::PasswordRefused);
    let board = StatusBoard::new();
    board.publish(s.snapshot());
    let mut picked = board.select(|_| true);
    picked.sort_by_key(|(k, _)| *k);
    assert!(picked[0].1.failing && !picked[0].1.password_refused);
    assert!(picked[0].1.next.is_some(), "a failed one is tried again");
    assert!(!picked[1].1.failing && picked[1].1.password_refused);
    assert_eq!(board.select(|k| *k == 2).len(), 1);
    // A sync that works clears it.
    let again = s.state(&1).unwrap().due;
    assert_eq!(s.take_due(again), vec![1]);
    s.finish(&1, again, Attempt::Synced);
    assert!(!s.snapshot()[&1].failing);
}

/// A due time that has come (an account waiting for another sync of the
/// person to end) is answered as no time, never as "now", so a status does
/// not tell when other syncs run; a time ahead is always after now.
#[test]
fn only_a_time_in_the_future_is_answered() {
    let base = Instant::now();
    let now = 1_800_000_000;
    assert_eq!(unix_if_future(base, base, now), None);
    assert_eq!(
        unix_if_future(base, base + Duration::from_secs(5), now),
        None,
        "a due time that has passed"
    );
    assert_eq!(
        unix_if_future(base + Duration::from_secs(300), base, now),
        Some(now + 300)
    );
    assert_eq!(
        unix_if_future(base + Duration::from_millis(400), base, now),
        Some(now + 1),
        "less than a second ahead is still after now"
    );
}
