//! Tests: the store on either back end.
//!
//! Store tests make their store with [`test_store`]: SQLite in memory, or,
//! inside [`on_postgres`], a PostgreSQL schema of its own
//! (`wemailit_sql::testing::TestDb`; a migrated one emptied after an earlier
//! test store of the process, see [`pool`]). The
//! `on_postgres!` list of a test module runs the
//! listed tests a second time that way, each as a test of its own: when
//! `WEMAILIT_TEST_DATABASE_URL` is set, and failing instead of skipping when
//! `WEMAILIT_REQUIRE_PG=1`.
//!
//! `WEMAILIT_TEST_ENGINE_PG=1` makes every engine opened in tests with
//! [`crate::StoreLocation::InMemory`] use a PostgreSQL schema instead
//! (a whole-suite run of the engine's tests on PostgreSQL, by hand).

use std::cell::Cell;

use super::Store;

thread_local! {
    /// Whether [`test_store`] makes PostgreSQL stores on this thread.
    static ON_POSTGRES: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// A new, empty, migrated store: SQLite in memory, or a PostgreSQL schema of
/// its own inside [`on_postgres`].
pub(crate) fn test_store() -> Store {
    match ON_POSTGRES.with(Cell::get) {
        None => Store::open_in_memory().unwrap(),
        #[cfg(feature = "postgres")]
        Some(label) => Store::open_test_postgres(label).unwrap(),
        #[cfg(not(feature = "postgres"))]
        Some(_) => unreachable!("PostgreSQL store tests need the postgres feature"),
    }
}

/// Whether [`test_store`] makes PostgreSQL stores on this thread.
pub(crate) fn testing_postgres() -> bool {
    ON_POSTGRES.with(Cell::get).is_some()
}

/// Runs `test` with [`test_store`] making PostgreSQL stores, when a test
/// database is configured (else prints `SKIPPED`; panics when
/// `WEMAILIT_REQUIRE_PG=1`).
pub(crate) fn run_on_postgres(label: &'static str, test: fn()) {
    #[cfg(feature = "postgres")]
    {
        use wemailit_sql::testing;
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                ON_POSTGRES.with(|c| c.set(None));
            }
        }
        if testing::base_config().is_none() {
            assert!(
                !testing::required(),
                "{label}: {} is not set but {}=1",
                testing::URL_VAR,
                testing::REQUIRE_VAR
            );
            eprintln!(
                "SKIPPED {label} on PostgreSQL: {} is not set",
                testing::URL_VAR
            );
            return;
        }
        ON_POSTGRES.with(|c| c.set(Some(label)));
        let _reset = Reset;
        test();
    }
    #[cfg(not(feature = "postgres"))]
    {
        let _ = test;
        eprintln!("SKIPPED {label} on PostgreSQL: built without the postgres feature");
    }
}

/// Whether engines opened with `StoreLocation::InMemory` in tests use
/// PostgreSQL (`WEMAILIT_TEST_ENGINE_PG=1`).
#[cfg(feature = "postgres")]
pub(crate) fn test_engines_on_postgres() -> bool {
    std::env::var("WEMAILIT_TEST_ENGINE_PG").is_ok_and(|v| v.trim() == "1")
}

#[cfg(feature = "postgres")]
pub(crate) use pool::TestSchema;

/// Test stores on PostgreSQL reuse migrated schemas.
///
/// Creating and migrating a schema is most of what a test store costs on
/// PostgreSQL: some 130 tables, indexes and their files. Measured over the
/// whole engine suite on PostgreSQL (`WEMAILIT_TEST_ENGINE_PG=1`), opening
/// the stores took about two thirds of all test time, up to 40 s each on a
/// busy machine, and starved the tests' own work. So a store's schema is
/// emptied when the store drops (each table that was written is emptied
/// and loses its planner statistics, every sequence is back at its start:
/// a migrated schema as new, with a new store id at the next open)
/// and the next test store of the process opens it instead of a new one. A
/// schema that cannot be emptied is dropped.
///
/// Free schemas are named `…_mailpool`; a process holds an advisory lock
/// for its process id while it runs, and the first test store of a process
/// drops the free schemas of processes that ended (their lock is free).
#[cfg(feature = "postgres")]
mod pool {
    use std::sync::{Mutex, OnceLock};

    use wemailit_sql::testing::{off_runtime, TestDb};
    use wemailit_sql::{Conn, PgConfig};

    /// The label of pooled schemas (the end of their names).
    const LABEL: &str = "mailpool";

    /// Emptied schemas free for the next test store of this process.
    static FREE: Mutex<Vec<TestDb>> = Mutex::new(Vec::new());

    /// The session holding this process's lock for as long as it runs
    /// (`None`: it could not be taken; schemas are then not reused).
    static KEEPER: OnceLock<Option<Mutex<Conn>>> = OnceLock::new();

    fn process_key(pid: u32) -> i64 {
        wemailit_sql::lock_key(&format!("wemailit.test.mailpool/{pid}"))
    }

    /// Takes this process's lock (once) and starts dropping the free schemas
    /// of processes that ended; whether schemas may be reused.
    fn keeper(base: &PgConfig) -> bool {
        KEEPER
            .get_or_init(|| {
                off_runtime(|| {
                    let conn = Conn::connect(base).ok()?;
                    if !conn
                        .try_advisory_lock(process_key(std::process::id()))
                        .ok()?
                    {
                        return None;
                    }
                    // Beside the tests, on a connection of its own: the
                    // first test stores need not wait for it.
                    let base = base.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = Conn::connect(&base).and_then(|c| drop_ended(&c)) {
                            eprintln!("could not drop the free test schemas of ended runs: {e}");
                        }
                    });
                    Some(Mutex::new(conn))
                })
            })
            .is_some()
    }

    /// Drops the pooled schemas of processes whose lock is free (ended).
    fn drop_ended(conn: &Conn) -> wemailit_sql::Result<()> {
        let names: Vec<String> = conn.query_map(
            "SELECT nspname::text FROM pg_namespace WHERE nspname LIKE 't%' ORDER BY 1",
            (),
            |r| r.get(0),
        )?;
        let me = std::process::id();
        for name in names {
            let Some(pid) = name
                .strip_suffix(&format!("_{LABEL}"))
                .and_then(|n| n.split('_').nth(1))
                .and_then(|p| p.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == me || wemailit_sql::validate_schema_name(&name).is_err() {
                continue;
            }
            let key = process_key(pid);
            if conn.try_advisory_lock(key)? {
                conn.batch(&format!("DROP SCHEMA IF EXISTS \"{name}\" CASCADE"))?;
                conn.query_map("SELECT pg_advisory_unlock(?1)", [key], |r| r.get::<bool>(0))?;
            }
        }
        Ok(())
    }

    /// Ends every other session on the schema, then empties each table that
    /// was ever written (its file is not empty; the schema's version
    /// excepted): one of over 1 MiB gets new empty files (`TRUNCATE`), so no
    /// test inherits the dead rows of the tests before; a smaller one has its
    /// rows deleted, which creates no files (creating files is what is slow
    /// on a busy disk). Their planner statistics are cleared and every
    /// sequence is set back to its start: the schema as the migrations left
    /// it, but for the rows they seed into `meta` (the requests to index
    /// contacts and events again, which an open of an empty store carries
    /// out and removes at once).
    fn empty(db: &TestDb) -> wemailit_sql::Result<()> {
        let conn = Conn::connect(&db.config().with_application_name("wemailit-test-reset"))?;
        conn.query_map(
            "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity \
             WHERE application_name = ?1 AND pid <> pg_backend_pid()",
            [db.schema()],
            |r| r.get::<Option<bool>>(0),
        )?;
        // Only this schema's relations are looked at, one at a time (sizing
        // or clearing one locks it: a query over every relation would wait
        // for the other schemas being emptied at the same moment).
        conn.batch(
            "DO $$
             DECLARE
                 ns oid := to_regnamespace(current_schema());
                 r record;
                 a record;
                 written oid[] := '{}';
                 big oid[] := '{}';
             BEGIN
                 FOR r IN SELECT c.oid FROM pg_class c
                           WHERE c.relnamespace = ns AND c.relkind = 'r'
                             AND c.relname <> 'schema_version'
                 LOOP
                     IF pg_relation_size(r.oid) > 0 THEN
                         written := written || r.oid;
                         IF pg_total_relation_size(r.oid) > 1048576 THEN
                             big := big || r.oid;
                         END IF;
                     END IF;
                 END LOOP;
                 -- Small tables: their rows deleted (no new files), with
                 -- triggers and foreign keys off (superuser only; else they
                 -- are truncated too).
                 BEGIN
                     PERFORM set_config('session_replication_role', 'replica', true);
                     FOR r IN SELECT w FROM unnest(written) w WHERE w <> ALL (big) LOOP
                         EXECUTE 'DELETE FROM ' || r.w::regclass::text;
                     END LOOP;
                     PERFORM set_config('session_replication_role', 'origin', true);
                 EXCEPTION WHEN insufficient_privilege THEN
                     big := written;
                 END;
                 -- Larger ones: new empty files, so no test inherits the
                 -- dead rows of the tests before.
                 IF cardinality(big) > 0 THEN
                     EXECUTE 'TRUNCATE ' || (SELECT string_agg(w::regclass::text, ', ')
                                               FROM unnest(big) w)
                         || ' CASCADE';
                 END IF;
                 FOR r IN SELECT c.relname::text AS t, c.oid FROM pg_class c
                           WHERE c.oid = ANY (written)
                 LOOP
                     PERFORM pg_clear_relation_stats(current_schema()::text, r.t);
                     FOR a IN SELECT attname::text AS n FROM pg_attribute
                               WHERE attrelid = r.oid AND attnum > 0 AND NOT attisdropped
                     LOOP
                         PERFORM pg_clear_attribute_stats(current_schema()::text, r.t, a.n,
                                                          false);
                     END LOOP;
                 END LOOP;
                 FOR r IN SELECT s.seqrelid::regclass AS s, s.seqstart FROM pg_sequence s
                           JOIN pg_class c ON c.oid = s.seqrelid
                           WHERE c.relnamespace = ns
                 LOOP
                     PERFORM setval(r.s, r.seqstart, false);
                 END LOOP;
             END $$;",
        )
    }

    /// A migrated, empty schema of this process, or a new one (`None`
    /// without a test database).
    pub(super) fn take(label: &str) -> Option<TestDb> {
        // Without settings, or bad ones, `or_skip` says why.
        let Some(Ok(base)) = wemailit_sql::testing::base_config() else {
            return TestDb::or_skip(label);
        };
        if !keeper(&base) {
            return TestDb::or_skip(label);
        }
        let free = FREE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        free.or_else(|| TestDb::or_skip(LABEL))
    }

    /// A test store's schema: emptied and kept for the next test store when
    /// the store drops (after its connection), or dropped if that fails.
    #[derive(Debug)]
    pub(crate) struct TestSchema(Option<TestDb>);

    impl TestSchema {
        pub(super) fn new(db: TestDb) -> Self {
            Self(Some(db))
        }

        /// Another connection to the schema (a second writer in a test).
        pub(super) fn connect(&self) -> wemailit_sql::Result<Conn> {
            self.0
                .as_ref()
                .expect("a test schema is held until it drops")
                .connect()
        }
    }

    impl Drop for TestSchema {
        fn drop(&mut self) {
            let Some(db) = self.0.take() else {
                return;
            };
            let pooled = db.schema().ends_with(&format!("_{LABEL}"));
            // Never panics (a test may already be panicking); on failure the
            // `TestDb` drops, and with it the schema.
            if !pooled {
                return;
            }
            match off_runtime(|| empty(&db)) {
                Ok(()) => FREE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(db),
                Err(e) => eprintln!(
                    "test schema {} could not be emptied, so it is dropped: {e}",
                    db.schema()
                ),
            }
        }
    }
}

#[cfg(feature = "postgres")]
impl Store {
    /// A store in a PostgreSQL test schema of its own: an emptied one of an
    /// earlier test store of this process, or a new one ([`pool`]).
    pub(crate) fn open_test_postgres(label: &str) -> crate::error::Result<Self> {
        let db = pool::take(label).unwrap_or_else(|| {
            panic!(
                "{label}: a PostgreSQL store was asked for, but {} is not set",
                wemailit_sql::testing::URL_VAR
            )
        });
        let config = db.config();
        let mut store = wemailit_sql::testing::off_runtime(|| Self::open_postgres(&config))?;
        store.test_db = Some(TestSchema::new(db));
        Ok(store)
    }

    /// A second connection to this test store's PostgreSQL schema, which
    /// takes none of the store's locks (another writer in a test).
    pub(crate) fn test_other_connection(&self) -> wemailit_sql::Conn {
        self.test_db
            .as_ref()
            .expect("a PostgreSQL test store")
            .connect()
            .unwrap()
    }
}

/// Generates, in a module `postgres`, one test per listed test function of
/// the enclosing module that runs it again on PostgreSQL ([`on_postgres`]).
macro_rules! on_postgres {
    ($($test:ident),+ $(,)?) => {
        mod postgres {
            $(
                #[test]
                fn $test() {
                    $crate::store::test_support::run_on_postgres(
                        stringify!($test),
                        super::$test,
                    );
                }
            )+
        }
    };
}
pub(crate) use on_postgres;
