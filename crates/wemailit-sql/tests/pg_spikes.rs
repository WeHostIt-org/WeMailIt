//! Spikes for the PostgreSQL plan's assumptions (docs: the step 1 report).
//! Each prints `SKIPPED` without `WEMAILIT_TEST_DATABASE_URL`, and fails
//! instead with `WEMAILIT_REQUIRE_PG=1`.

#![cfg(feature = "test-support")]
#![allow(clippy::too_many_lines)]

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use postgres::types::{ToSql, Type};
use wemailit_sql::testing::{off_runtime, TestDb};
use wemailit_sql::{params, Conn, ErrorClass, SslMode};

fn db(label: &str) -> Option<TestDb> {
    TestDb::or_skip(label)
}

/// Spike: the synchronous client works inside `spawn_blocking`, called from a
/// current-thread runtime (as `#[tokio::test]` is) and from a multi-thread
/// runtime (as the server is).
#[tokio::test(flavor = "current_thread")]
async fn client_works_in_spawn_blocking_from_current_thread_runtime() {
    let Some(db) = db("spawn_blocking_ct") else {
        return;
    };
    let config = db.config();
    let schema = tokio::task::spawn_blocking(move || {
        let conn = Conn::connect(&config).unwrap();
        conn.query_row("SELECT current_schema()", (), |r| r.get::<String>(0))
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(schema, db.schema());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_works_in_spawn_blocking_from_multi_thread_runtime() {
    let Some(db) = db("spawn_blocking_mt") else {
        return;
    };
    let config = db.config();
    // Keep one connection across several blocking calls, as `Db` does.
    let conn = tokio::task::spawn_blocking(move || Conn::connect(&config).unwrap())
        .await
        .unwrap();
    let conn = std::sync::Arc::new(std::sync::Mutex::new(conn));
    for i in 0..5i64 {
        let conn = conn.clone();
        let got = tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap();
            conn.query_row("SELECT ?1::bigint * 2", params![i], |r| r.get::<i64>(0))
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(got, i * 2);
    }
    // Dropping it right here, on the async worker, is fine since the fix for
    // code review H1 (see conn_drop_and_cancel_are_safe_on_a_runtime_thread).
    drop(conn);
}

/// Spike: `std::thread::scope` from inside a current-thread async test (the
/// plan's wrapper for `AppState::open`).
#[tokio::test(flavor = "current_thread")]
async fn client_works_inside_thread_scope_from_async_test() {
    let Some(db) = db("thread_scope") else { return };
    let config = db.config();
    let n = std::thread::scope(|s| {
        s.spawn(|| {
            let conn = Conn::connect(&config).unwrap();
            conn.batch("CREATE TABLE t (x BIGINT)").unwrap();
            conn.execute("INSERT INTO t VALUES (?1), (?2)", params![1, 2])
                .unwrap();
            conn.query_row("SELECT count(*) FROM t", (), |r| r.get::<i64>(0))
                .unwrap()
        })
        .join()
        .unwrap()
    });
    assert_eq!(n, 2);
    // And the helper that does the same.
    let m = off_runtime(|| {
        Conn::connect(&config)
            .unwrap()
            .query_row("SELECT 7", (), |r| r.get::<i64>(0))
            .unwrap()
    });
    assert_eq!(m, 7);
}

const PROBE_VAR: &str = "WEMAILIT_SQL_PROBE";
const RUNTIME_PANIC: &str = "Cannot start a runtime from within a runtime";

/// True in the child process of [`run_probe`] for `test`.
fn in_probe(test: &str) -> bool {
    std::env::var(PROBE_VAR).is_ok_and(|v| v == test)
}

/// Runs test `test` again in a child process (a panic on a runtime thread
/// while unwinding may abort, which would take the whole test run with it)
/// and returns whether it succeeded and its output.
fn run_probe(name: &str) -> (bool, String) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(PROBE_VAR, name)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

fn current_thread_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// The `postgres` crate's own client, connected off the runtime, for the
/// probes that show what the library does without this crate's fixes.
fn raw_client() -> postgres::Client {
    let url = std::env::var(wemailit_sql::testing::URL_VAR).unwrap();
    let mut config: postgres::Config = url.parse().unwrap();
    if let Some(file) = std::env::var_os(wemailit_sql::testing::PASSWORD_FILE_VAR) {
        let text = std::fs::read_to_string(file).unwrap();
        config.password(text.trim_end());
    } else if let Ok(password) = std::env::var(wemailit_sql::testing::PASSWORD_VAR) {
        config.password(password);
    }
    config.connect(postgres::NoTls).unwrap()
}

/// Spike, the negative side: using the client directly on an async runtime
/// thread panics ("Cannot start a runtime from within a runtime").
#[test]
fn client_panics_on_an_async_runtime_thread() {
    const NAME: &str = "client_panics_on_an_async_runtime_thread";
    if in_probe(NAME) {
        // The child: try it, and let it panic.
        let config = wemailit_sql::testing::base_config().unwrap().unwrap();
        current_thread_runtime().block_on(async {
            let _conn = Conn::connect(&config);
        });
        println!("PROBE-NO-PANIC");
        return;
    }
    let Some(_db) = db("runtime_probe") else {
        return;
    };
    let (ok, text) = run_probe(NAME);
    assert!(!ok, "the probe should fail:\n{text}");
    assert!(!text.contains("PROBE-NO-PANIC"), "{text}");
    assert!(text.contains(RUNTIME_PANIC), "{text}");
}

/// Proof for code review H1: the `postgres` crate's own `Client` panics when
/// it is DROPPED on an async runtime thread (its `Drop` closes the
/// connection through `block_on`), and so does `CancelToken::cancel_query`.
#[test]
fn library_client_drop_and_cancel_panic_on_a_runtime_thread() {
    const NAME: &str = "library_client_drop_and_cancel_panic_on_a_runtime_thread";
    if in_probe(NAME) {
        let mode = std::env::var("WEMAILIT_SQL_PROBE_MODE").unwrap_or_default();
        let client = raw_client();
        if mode == "cancel" {
            // The client stays outside the runtime, so only the cancel can
            // panic (a second panic while unwinding would abort slowly).
            let token = client.cancel_token();
            current_thread_runtime().block_on(async {
                let _ = token.cancel_query(postgres::NoTls);
                println!("PROBE-CANCEL-RETURNED");
            });
            drop(client);
        } else {
            current_thread_runtime().block_on(async move {
                drop(client);
                println!("PROBE-DROP-RETURNED");
            });
        }
        return;
    }
    let Some(_db) = db("library_drop_probe") else {
        return;
    };
    for mode in ["drop", "cancel"] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture", "--test-threads=1"])
            .env(PROBE_VAR, NAME)
            .env("WEMAILIT_SQL_PROBE_MODE", mode)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "observed library {mode} on a runtime thread: success={}",
            out.status.success()
        );
        assert!(
            !out.status.success(),
            "{mode}: the probe should fail:\n{text}"
        );
        assert!(!text.contains("RETURNED"), "{mode}: {text}");
        assert!(text.contains(RUNTIME_PANIC), "{mode}: {text}");
    }
}

/// The fix for H1: dropping this crate's `Conn`, and cancelling through its
/// `CancelHandle`, on an async runtime thread do not panic, and the closed
/// connection really goes away.
#[test]
fn conn_drop_and_cancel_are_safe_on_a_runtime_thread() {
    const NAME: &str = "conn_drop_and_cancel_are_safe_on_a_runtime_thread";
    if in_probe(NAME) {
        let config = wemailit_sql::testing::base_config().unwrap().unwrap();
        let conn = Conn::connect(&config).unwrap();
        let pid: i32 = conn
            .query_row("SELECT pg_backend_pid()", (), |r| r.get(0))
            .unwrap();
        let handle = conn.cancel_handle();
        let watcher = Conn::connect(&config).unwrap();
        // Off the runtime, a long statement for the cancel to hit; cancel
        // from inside a runtime until it ends.
        let conn = std::thread::scope(|s| {
            let runner = s.spawn(move || {
                let result = conn.execute("SELECT pg_sleep(30)", ());
                (conn, result)
            });
            let rt = current_thread_runtime();
            let deadline = Instant::now() + Duration::from_secs(20);
            while !runner.is_finished() && Instant::now() < deadline {
                rt.block_on(async { handle.cancel().unwrap() });
                std::thread::sleep(Duration::from_millis(100));
            }
            let (conn, result) = runner.join().unwrap();
            let err = result.unwrap_err();
            assert!(err.is_cancelled(), "{err}");
            conn
        });
        println!("PROBE-CANCEL-OK");
        current_thread_runtime().block_on(async move { drop(conn) });
        println!("PROBE-DROP-OK");
        // The close ran on its own thread: the backend goes away.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let alive: i64 = watcher
                .query_row(
                    "SELECT count(*) FROM pg_stat_activity WHERE pid = ?1",
                    params![pid],
                    |r| r.get(0),
                )
                .unwrap();
            if alive == 0 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the dropped connection stayed open"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("PROBE-CLOSED");
        return;
    }
    let Some(_db) = db("conn_drop_probe") else {
        return;
    };
    let (ok, text) = run_probe(NAME);
    assert!(ok, "the probe failed:\n{text}");
    for marker in ["PROBE-CANCEL-OK", "PROBE-DROP-OK", "PROBE-CLOSED"] {
        assert!(text.contains(marker), "{marker}: {text}");
    }
    assert!(!text.contains(RUNTIME_PANIC), "{text}");
}

/// Proof for security H1 / code review H2: in PostgreSQL, `COMMIT` of a
/// transaction in which a statement failed is not an error; the server
/// answers ROLLBACK. (`Tx::commit` refuses it; see tests/both.rs.)
#[test]
fn commit_of_an_aborted_transaction_is_silent_in_the_protocol() {
    let Some(db) = db("aborted_commit") else {
        return;
    };
    let conn = db.connect().unwrap();
    conn.batch("CREATE TABLE a (x BIGINT UNIQUE)").unwrap();
    conn.batch("INSERT INTO a VALUES (1)").unwrap();
    conn.batch("BEGIN; INSERT INTO a VALUES (2)").unwrap();
    assert!(conn.batch("INSERT INTO a VALUES (1)").is_err());
    // The raw COMMIT succeeds...
    conn.batch("COMMIT").unwrap();
    // ...but nothing of the transaction was kept.
    let n: i64 = conn
        .query_row("SELECT count(*) FROM a", (), |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);

    // Through the adapter the same sequence is an error.
    let tx = conn.write().unwrap();
    tx.execute("INSERT INTO a VALUES (?1)", params![2]).unwrap();
    assert!(tx.execute("INSERT INTO a VALUES (?1)", params![1]).is_err());
    assert!(matches!(
        tx.commit(),
        Err(wemailit_sql::Error::TransactionAborted)
    ));
}

/// Spike: `u32` would bind as OID with postgres-types; through this crate it
/// binds to integer columns, range-checked.
#[test]
fn u32_binds_as_an_integer_never_an_oid() {
    let Some(db) = db("u32") else { return };
    let conn = db.connect().unwrap();
    conn.batch("CREATE TABLE n (i4 INTEGER, i8 BIGINT, i2 SMALLINT)")
        .unwrap();
    conn.execute(
        "INSERT INTO n (i8, i4, i2) VALUES (?1, ?2, ?3)",
        params![u32::MAX, 5u32, 6u32],
    )
    .unwrap();
    let (i8, i4, i2): (u32, u32, u32) = conn
        .query_row("SELECT i8, i4, i2 FROM n", (), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!((i8, i4, i2), (u32::MAX, 5, 6));
    // Out of range for INTEGER: a parameter error, not a silent wrap.
    let err = conn
        .execute("UPDATE n SET i4 = ?1", params![u32::MAX])
        .unwrap_err();
    let text = err.to_string();
    println!("observed u32::MAX into INTEGER: {text}");
    assert!(text.contains("out of range"), "{text}");
    assert!(!text.contains("4294967295"), "{text}");

    // The assumption itself: postgres-types maps u32 to OID only.
    assert!(<u32 as ToSql>::accepts(&Type::OID));
    assert!(!<u32 as ToSql>::accepts(&Type::INT4));
    assert!(!<u32 as ToSql>::accepts(&Type::INT8));
}

/// Spike: SUM(bigint) and SUM(integer) types, and binding against NUMERIC.
#[test]
fn sum_types() {
    let Some(db) = db("sum_types") else { return };
    let conn = db.connect().unwrap();
    conn.batch("CREATE TABLE s (b BIGINT, i INTEGER)").unwrap();
    conn.execute(
        "INSERT INTO s VALUES (?1, ?2), (?3, ?4)",
        params![i64::MAX / 2, 1, i64::MAX / 2, 2],
    )
    .unwrap();
    let types: (String, String, String) = conn
        .query_row(
            "SELECT pg_typeof(SUM(b))::text, pg_typeof(SUM(i))::text, pg_typeof(SUM(b)::bigint)::text FROM s",
            (),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(types, ("numeric".into(), "bigint".into(), "bigint".into()));
    let (sum_b, sum_i): (i64, i64) = conn
        .query_row("SELECT SUM(b), SUM(i) FROM s", (), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((sum_b, sum_i), (i64::MAX - 1, 3));
    // A NUMERIC beyond i64 reads as a float, never as a wrapped integer.
    conn.execute("INSERT INTO s VALUES (?1, 0)", params![i64::MAX])
        .unwrap();
    let big = conn.query_row("SELECT SUM(b) FROM s", (), |r| r.get::<i64>(0));
    assert!(big.is_err(), "{big:?}");
    let big: f64 = conn
        .query_row("SELECT SUM(b) FROM s", (), |r| r.get(0))
        .unwrap();
    assert!(big > 1.3e19, "{big}");
    // A placeholder compared with NUMERIC infers NUMERIC; integers bind to it.
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM s HAVING SUM(i) >= ?1",
            params![3],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 3);
    let avg: f64 = conn
        .query_row("SELECT AVG(i) FROM s", (), |r| r.get(0))
        .unwrap();
    assert!((avg - 1.0).abs() < 1e-9, "{avg}");
}

/// Spike: a cancel request and a statement timeout both end the statement
/// with SQLSTATE 57014, class Cancelled; the connection stays usable.
#[test]
fn cancel_and_statement_timeout() {
    let Some(db) = db("cancel") else { return };
    let conn = db.connect().unwrap();
    let handle = conn.cancel_handle();
    let started = Instant::now();
    let done = std::sync::atomic::AtomicBool::new(false);
    let err = std::thread::scope(|s| {
        // Cancel every 200 ms until the statement ends: a slow runner may not
        // have started it when the first request arrives (nothing is sent
        // while it is not running).
        s.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(200));
                handle.cancel().unwrap();
            }
        });
        let err = conn.execute("SELECT pg_sleep(60)", ()).unwrap_err();
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        err
    });
    assert!(
        started.elapsed() < Duration::from_secs(50),
        "cancel took {:?}",
        started.elapsed()
    );
    println!("observed cancel after {:?}: {err}", started.elapsed());
    assert_eq!(err.class(), ErrorClass::Cancelled, "{err}");
    assert_eq!(err.sqlstate(), Some("57014"));
    assert!(!conn.is_broken());
    assert_eq!(
        conn.query_row("SELECT 1", (), |r| r.get::<i64>(0)).unwrap(),
        1
    );

    let started = Instant::now();
    let tx = conn.read().unwrap();
    tx.set_statement_timeout(Duration::from_millis(200))
        .unwrap();
    let err = tx.execute("SELECT pg_sleep(60)", ()).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(50));
    assert!(err.is_cancelled(), "{err}");
    drop(tx);
    // SET LOCAL ended with the transaction.
    let timeout: String = conn
        .query_row("SHOW statement_timeout", (), |r| r.get(0))
        .unwrap();
    assert_eq!(timeout, "0");
}

/// Spike: when the server kills the backend, the next call fails as
/// `ConnectionLost`, the connection says it is broken, and a new connection
/// with the same configuration works.
#[test]
fn reconnect_after_the_server_kills_the_connection() {
    let Some(db) = db("reconnect") else { return };
    let conn = db.connect().unwrap();
    conn.batch("CREATE TABLE r (x BIGINT)").unwrap();
    let pid: i32 = conn
        .query_row("SELECT pg_backend_pid()", (), |r| r.get(0))
        .unwrap();
    let admin = db.connect().unwrap();
    // With a timeout, pg_terminate_backend waits until the backend is gone.
    let killed: bool = admin
        .query_row(
            "SELECT pg_terminate_backend(?1, 30000)",
            params![pid],
            |r| r.get(0),
        )
        .unwrap();
    assert!(killed);

    let err = conn
        .execute("INSERT INTO r VALUES (?1)", params![1])
        .unwrap_err();
    assert_eq!(err.class(), ErrorClass::ConnectionLost, "{err}");
    assert!(err.is_connection_lost());
    assert!(conn.is_broken());
    // Every later call fails the same way, quickly.
    let again = conn
        .query_row("SELECT 1", (), |r| r.get::<i64>(0))
        .unwrap_err();
    println!("observed after pg_terminate_backend: {err} / then: {again}");
    assert_eq!(again.class(), ErrorClass::ConnectionLost, "{again}");
    drop(conn);

    let fresh = db.connect().unwrap();
    fresh
        .execute("INSERT INTO r VALUES (?1)", params![2])
        .unwrap();
    let n: i64 = fresh
        .query_row("SELECT count(*) FROM r", (), |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
}

/// The server kills the connection while `query_until` walks a cursor (the
/// callback runs between two FETCHes): the next FETCH fails as
/// `ConnectionLost` and the connection says it is broken. (The error mapping of the cursor's prepare and FETCH
/// must be able to see the closed client; it borrowed it before.)
#[test]
fn a_connection_killed_during_a_cursor_is_lost() {
    let Some(db) = db("cursor_killed") else {
        return;
    };
    off_runtime(|| {
        let conn = db.connect().unwrap();
        conn.batch("CREATE TABLE k (x BIGINT); INSERT INTO k SELECT generate_series(1, 2000);")
            .unwrap();
        let pid: i32 = conn
            .query_row("SELECT pg_backend_pid()", (), |r| r.get(0))
            .unwrap();
        let admin = db.connect().unwrap();
        let tx = conn.write().unwrap();
        let mut seen = 0;
        let err = tx
            .query_until("SELECT x FROM k ORDER BY x", (), |_| {
                seen += 1;
                if seen == 1 {
                    let killed: bool = admin
                        .query_row(
                            "SELECT pg_terminate_backend(?1, 30000)",
                            params![pid],
                            |r| r.get(0),
                        )
                        .unwrap();
                    assert!(killed);
                }
                Ok(std::ops::ControlFlow::Continue(()))
            })
            .unwrap_err();
        assert!(
            seen < 2000,
            "the rows after the first batch were not fetched"
        );
        assert_eq!(err.class(), ErrorClass::ConnectionLost, "{err}");
        assert!(err.is_connection_lost(), "{err}");
        drop(tx);
        assert!(conn.is_broken());
    });
}

/// Spike: TLS. Construction for require / verify-full is covered by the unit
/// tests; here, asking for TLS from the local server (which has none) fails
/// clearly instead of falling back to plain text.
#[test]
fn tls_is_never_downgraded() {
    let Some(db) = db("tls") else { return };
    let ssl: String = db
        .connect()
        .unwrap()
        .query_row("SHOW ssl", (), |r| r.get(0))
        .unwrap();
    if ssl == "on" {
        println!("SKIPPED tls_is_never_downgraded: this test server has TLS on");
        return;
    }
    for mode in [SslMode::Require, SslMode::VerifyFull] {
        let err = Conn::connect(&db.config().with_sslmode(mode)).unwrap_err();
        let text = err.to_string();
        println!("observed {mode:?} against a server without TLS: {text}");
        assert!(text.to_lowercase().contains("tls"), "{mode:?}: {text}");
    }
}

/// A wrong password: SQLSTATE 28P01, and neither password appears.
#[test]
fn wrong_password_is_reported_without_secrets() {
    let Some(db) = db("password") else { return };
    let config = db
        .config()
        .with_password(zeroize::Zeroizing::new("wrong-pass-XYZ".to_owned()));
    let err = Conn::connect(&config).unwrap_err();
    println!("observed wrong password: {err}");
    assert_eq!(err.sqlstate(), Some("28P01"), "{err}");
    let shown = format!("{err} {err:?} {config:?}");
    assert!(!shown.contains("wrong-pass-XYZ"), "{shown}");
}

/// The schema search path, statement cache bound, and the advisory locks.
#[test]
fn schema_cache_and_locks() {
    let Some(db) = db("schema_cache_locks") else {
        return;
    };
    let other = db.another("other").unwrap();
    let conn = db.connect().unwrap();
    let conn2 = other.connect().unwrap();
    conn.batch("CREATE TABLE only_here (x BIGINT)").unwrap();
    let in_other = conn2.execute("SELECT * FROM only_here", ());
    assert_eq!(in_other.unwrap_err().sqlstate(), Some("42P01"));

    // Texts run twice enter the cache, up to its bound.
    for _ in 0..2 {
        for i in 0..300 {
            let sql = format!("SELECT {i}::bigint + ?1");
            let v: i64 = conn.query_row(&sql, params![1], |r| r.get(0)).unwrap();
            assert_eq!(v, i + 1);
        }
    }
    let cached = conn.pg_statement_cache_len().unwrap();
    assert!(cached <= 256 && cached > 200, "{cached}");
    conn.batch("SELECT 1").unwrap();
    assert_eq!(conn.pg_statement_cache_len(), Some(0));

    // Session lock: one holder at a time.
    let key = wemailit_sql::lock_key(&format!("wemailit.test.{}", db.schema()));
    assert!(conn.try_advisory_lock(key).unwrap());
    assert!(!conn2.try_advisory_lock(key).unwrap());

    // Transaction lock: the second writer waits for the first to commit. The
    // order is checked, not a duration (a slow runner may start the waiter
    // late): the waiter, once it has the lock, sees the first writer's row.
    let xkey = wemailit_sql::lock_key(&format!("wemailit.test.x.{}", db.schema()));
    let c = db.connect().unwrap();
    let tx = conn.write_immediate(xkey).unwrap();
    tx.execute("INSERT INTO only_here VALUES (?1)", params![1])
        .unwrap();
    let seen = std::thread::scope(|s| {
        let waiter = s.spawn(move || {
            let tx = c.write_immediate(xkey).unwrap();
            let seen: i64 = tx
                .query_row("SELECT count(*) FROM only_here", (), |r| r.get(0))
                .unwrap();
            tx.commit().unwrap();
            seen
        });
        std::thread::sleep(Duration::from_millis(400));
        tx.commit().unwrap();
        waiter.join().unwrap()
    });
    assert_eq!(seen, 1, "the waiter ran before the first writer committed");

    // A held lock cannot hang a writer for ever: past its lock timeout,
    // write_immediate fails as Busy (security M4, sequence B).
    let holder = db.connect().unwrap();
    let held = holder.write_immediate(xkey).unwrap();
    let impatient = Conn::connect(
        &db.config()
            .with_lock_timeout(Some(Duration::from_millis(300))),
    )
    .unwrap();
    let started = Instant::now();
    let err = impatient.write_immediate(xkey).unwrap_err();
    println!(
        "observed write_immediate on a held key with lock_timeout 300 ms: {err} after {:?}",
        started.elapsed()
    );
    assert_eq!(err.class(), ErrorClass::Busy, "{err}");
    assert!(!impatient.in_transaction());
    drop(held);
    // Usable again, and the lock is free now.
    impatient.write_immediate(xkey).unwrap().commit().unwrap();
}

/// [unverified in the plan] How long a schema with about 40 tables takes to
/// create (the per-test cost of the baseline migration).
#[test]
fn schema_creation_cost() {
    let Some(db) = db("cost") else { return };
    let conn = db.connect().unwrap();
    let ddl = forty_tables();
    let started = Instant::now();
    let tx = conn.write().unwrap();
    tx.batch(&ddl).unwrap();
    tx.commit().unwrap();
    let elapsed = started.elapsed();
    // A measurement, not a limit (Windows file scanning makes it noisy).
    println!("40 tables with indexes in one transaction: {elapsed:?}");
}

fn forty_tables() -> String {
    let mut ddl = String::new();
    for i in 0..40 {
        write!(
            ddl,
            "CREATE TABLE t{i} (id BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, \
             owner TEXT NOT NULL, flag SMALLINT NOT NULL DEFAULT 0 CHECK (flag IN (0, 1)), \
             data BYTEA, at BIGINT NOT NULL, UNIQUE (owner, at)); \
             CREATE INDEX t{i}_at ON t{i} (at);"
        )
        .unwrap();
    }
    ddl
}

/// Drops the databases a test made, also when it panics.
struct Cleanup<'a>(&'a Conn, Vec<String>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        for name in self.1.iter().rev() {
            let _ = self
                .0
                .batch(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"));
        }
    }
}

/// The plan's fallback when per-test migrations are slow: a migrated template
/// database copied per test. Measures `CREATE DATABASE … TEMPLATE` with both
/// strategies.
#[test]
fn template_database_cost() {
    let Some(db) = db("template_cost") else {
        return;
    };
    let base = db.base().clone();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let stamp = format!("wemailit_test_{}_{nanos}", std::process::id());
    let template = format!("{stamp}_tpl");
    let admin = Conn::connect(&base).unwrap();
    let _cleanup = Cleanup(
        &admin,
        vec![
            template.clone(),
            format!("{stamp}_file_copy"),
            format!("{stamp}_wal_log"),
        ],
    );
    admin.batch(&format!("CREATE DATABASE {template}")).unwrap();
    {
        let tpl = Conn::connect(&base.clone().with_database(&template)).unwrap();
        tpl.batch(&forty_tables()).unwrap();
    }
    for strategy in ["FILE_COPY", "WAL_LOG"] {
        let copy = format!("{stamp}_{}", strategy.to_lowercase());
        let started = Instant::now();
        admin
            .batch(&format!(
                "CREATE DATABASE {copy} TEMPLATE {template} STRATEGY {strategy}"
            ))
            .unwrap();
        let elapsed = started.elapsed();
        println!("CREATE DATABASE from a 40-table template, {strategy}: {elapsed:?}");
        let tables: i64 = Conn::connect(&base.clone().with_database(&copy))
            .unwrap()
            .query_row(
                "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'",
                (),
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 40);
        admin
            .batch(&format!("DROP DATABASE {copy} WITH (FORCE)"))
            .unwrap();
    }
}

/// Measurement for the step 2b decision (code review point 4): the wall time
/// of one test's 40-table schema when 1, 4 or 8 tests create theirs at the
/// same moment. Prints the numbers; asserts nothing about them. Run alone
/// (`--exact --test-threads=1`) for clean numbers.
#[test]
fn schema_creation_cost_in_parallel() {
    let Some(db) = db("parallel_cost") else {
        return;
    };
    let ddl = forty_tables();
    for parallel in [1usize, 4, 8] {
        for round in 0..3 {
            let barrier = std::sync::Barrier::new(parallel);
            let times: Vec<Duration> = std::thread::scope(|s| {
                let workers: Vec<_> = (0..parallel)
                    .map(|k| {
                        let (db, ddl, barrier) = (&db, &ddl, &barrier);
                        s.spawn(move || {
                            barrier.wait();
                            let started = Instant::now();
                            let test = db.another(&format!("p{parallel}_{round}_{k}")).unwrap();
                            let conn = test.connect().unwrap();
                            let tx = conn.write().unwrap();
                            tx.batch(ddl).unwrap();
                            tx.commit().unwrap();
                            let elapsed = started.elapsed();
                            drop(conn);
                            drop(test);
                            elapsed
                        })
                    })
                    .collect();
                workers.into_iter().map(|w| w.join().unwrap()).collect()
            });
            let ms: Vec<u128> = times.iter().map(Duration::as_millis).collect();
            let max = ms.iter().max().copied().unwrap_or(0);
            let mean = ms.iter().sum::<u128>() / ms.len() as u128;
            println!(
                "MEASURE schema+40 tables, {parallel} in parallel, round {round}: \
                 mean {mean} ms, max {max} ms, each {ms:?}"
            );
        }
    }
}

/// Security review M1: a `ROLLBACK` that a late cancel stops (57014) leaves
/// the session inside an aborted transaction. The adapter retries once (the
/// cancel is consumed by then), and when it still cannot end the transaction
/// it marks the connection broken, so its owner replaces it instead of
/// running every later statement into 25P02. The faults are real: the
/// backend cancels its own statement.
#[test]
fn a_rollback_that_cannot_end_the_transaction_breaks_the_connection() {
    let Some(db) = db("rollback_fault") else {
        return;
    };
    let conn = db.connect().unwrap();
    conn.batch("CREATE TABLE f (x BIGINT)").unwrap();
    let count = |c: &Conn| c.query_row("SELECT count(*) FROM f", (), |r| r.get::<i64>(0));

    // One stopped ROLLBACK (a drop): the retry ends the transaction.
    conn.inject_rollback_faults(1);
    let tx = conn.write().unwrap();
    tx.execute("INSERT INTO f VALUES (1)", ()).unwrap();
    drop(tx);
    assert!(!conn.is_broken());
    assert!(!conn.in_transaction());
    assert_eq!(
        count(&conn).unwrap(),
        0,
        "rolled back, and the session is usable"
    );

    // One stopped ROLLBACK (an explicit rollback): the same.
    conn.inject_rollback_faults(1);
    let tx = conn.write().unwrap();
    tx.execute("INSERT INTO f VALUES (2)", ()).unwrap();
    tx.rollback().unwrap();
    assert!(!conn.is_broken());
    assert_eq!(count(&conn).unwrap(), 0);

    // Twice stopped: the transaction is still open on the server.
    conn.inject_rollback_faults(2);
    let tx = conn.write().unwrap();
    tx.execute("INSERT INTO f VALUES (3)", ()).unwrap();
    assert!(tx.rollback().is_err());
    assert!(conn.is_broken());
    assert!(!conn.in_transaction(), "the adapter's own state is reset");
    let err = count(&conn).unwrap_err();
    assert_eq!(err.sqlstate(), Some("25P02"), "{err}");
    drop(conn);

    // A commit after a failed statement rolls back; a stopped ROLLBACK there
    // (inside the already aborted transaction it cannot be retried) breaks
    // the connection too.
    let conn = db.connect().unwrap();
    conn.inject_rollback_faults(1);
    let tx = conn.write().unwrap();
    assert!(tx.execute("INSERT INTO nope VALUES (1)", ()).is_err());
    assert!(matches!(
        tx.commit(),
        Err(wemailit_sql::Error::TransactionAborted)
    ));
    assert!(conn.is_broken());
    drop(conn);

    // A write lock that cannot be taken, then a stopped ROLLBACK: broken.
    let conn = db.connect().unwrap();
    let holder = db.connect().unwrap();
    let key = wemailit_sql::lock_key("rollback-fault-test");
    let held = holder.write_immediate(key).unwrap();
    conn.set_lock_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    conn.inject_rollback_faults(1);
    let err = conn.write_immediate(key).unwrap_err();
    assert!(err.class() == ErrorClass::Busy, "{err}");
    assert!(conn.is_broken());
    held.commit().unwrap();

    // reset_after_panic on a lost transaction: one fault is recovered.
    let conn = db.connect().unwrap();
    conn.inject_rollback_faults(1);
    std::mem::forget(conn.write().unwrap());
    conn.reset_after_panic();
    assert!(!conn.is_broken());
    assert_eq!(count(&conn).unwrap(), 0);
}
