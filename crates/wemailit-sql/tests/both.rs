//! The same small suite on SQLite (always) and on PostgreSQL (when
//! `WEMAILIT_TEST_DATABASE_URL` is set; `SKIPPED` otherwise, a failure with
//! `WEMAILIT_REQUIRE_PG=1`).

use wemailit_sql::{params, Conn, Dialect, Error, ErrorClass, OptionalExt, Value};

fn sqlite_conn() -> Conn {
    Conn::open_sqlite_in_memory().unwrap()
}

macro_rules! both {
    ($($name:ident),* $(,)?) => {
        mod sqlite {
            $(
                #[test]
                fn $name() {
                    super::$name(&super::sqlite_conn());
                }
            )*
        }

        #[cfg(feature = "test-support")]
        mod pg {
            $(
                #[test]
                fn $name() {
                    let Some(db) = wemailit_sql::testing::TestDb::or_skip(stringify!($name)) else {
                        return;
                    };
                    let conn = db.connect().unwrap();
                    super::$name(&conn);
                }
            )*
        }
    };
}

both!(
    crud_round_trip,
    placeholder_styles,
    lenient_integers_and_booleans,
    blobs_and_text,
    dynamic_values,
    integer_lists,
    transactions_roll_back_on_drop,
    unique_violation_hides_the_value,
    no_rows,
    usable_after_a_failed_statement_in_a_transaction,
    aggregates_read_as_integers,
    batches,
    read_transactions_refuse_writes,
    commit_after_a_failed_statement_is_refused,
    savepoints_undo_one_statement,
    query_until_stops_early,
    nul_in_text_is_refused_alike,
    arrays_and_slices_as_parameter_lists,
    postgres_placeholder_mistakes_fail_on_both,
    session_timeouts,
    dynamic_sql_does_not_flood_the_statement_cache,
    watch_stops_a_statement_past_its_deadline,
    watch_stops_a_statement_once_cancelled,
    a_watch_leaves_no_cancel_for_later_statements,
    statements_and_built_parameter_lists,
);

/// A statement that runs until stopped (about a minute on PostgreSQL).
fn endless(conn: &Conn) -> &'static str {
    conn.dialect().pick(
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
        "SELECT count(*) FROM (SELECT pg_sleep(60)) s",
    )
}

fn watch_stops_a_statement_past_its_deadline(conn: &Conn) {
    let started = std::time::Instant::now();
    let watch = conn
        .watch(std::time::Duration::from_millis(300), None)
        .unwrap();
    let err = conn
        .query_row(endless(conn), (), |r| r.get::<i64>(0))
        .unwrap_err();
    assert_eq!(err.class(), ErrorClass::Cancelled, "{err}");
    assert!(watch.expired() && !watch.cancelled());
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    drop(watch);
    // Closed: the next statements run at once (no request left over stops
    // them), and the connection is fine.
    statements_run_after_a_watch(conn);
    assert!(!conn.watch_expired());
}

/// Several statements right after a watch closed, none of them stopped.
fn statements_run_after_a_watch(conn: &Conn) {
    for _ in 0..5 {
        let one: i64 = conn.query_row("SELECT 1", (), |r| r.get(0)).unwrap();
        assert_eq!(one, 1);
    }
    let tx = conn.write().unwrap();
    let one: i64 = tx.query_row("SELECT 1", (), |r| r.get(0)).unwrap();
    assert_eq!(one, 1);
    tx.commit().unwrap();
}

fn watch_stops_a_statement_once_cancelled(conn: &Conn) {
    use std::sync::atomic::{AtomicBool, Ordering};
    // Set before the statement starts: it is stopped as soon as it runs,
    // whatever the timing.
    let flag = std::sync::Arc::new(AtomicBool::new(true));
    let watch = conn
        .watch(std::time::Duration::from_secs(3600), Some(flag.clone()))
        .unwrap();
    let err = conn
        .query_row(endless(conn), (), |r| r.get::<i64>(0))
        .unwrap_err();
    assert_eq!(err.class(), ErrorClass::Cancelled, "{err}");
    assert!(watch.cancelled() && !watch.expired());
    drop(watch);
    statements_run_after_a_watch(conn);

    // Set by another thread while the statement runs, inside a transaction
    // that then commits what came before.
    setup(conn);
    flag.store(false, Ordering::Relaxed);
    let tx = conn.write().unwrap();
    add(&tx, "kept@example.org", 1);
    let probe = conn.watch_probe();
    std::thread::scope(|s| {
        s.spawn(|| {
            while !probe.has_cancel_flag() {
                std::thread::yield_now();
            }
            // No wait needed: only a running statement is cancelled, so the
            // request goes to the endless one whenever it starts.
            flag.store(true, Ordering::Relaxed);
        });
        // The watch closes inside the savepoint, before it is undone (an
        // open watch whose flag is set stops every statement, the undo too).
        let err = tx
            .savepoint(|sp| {
                let watch = sp.watch(std::time::Duration::from_secs(3600), Some(flag.clone()))?;
                let result = sp.query_row(endless(conn), (), |r| r.get::<i64>(0));
                assert!(watch.cancelled() && !watch.expired());
                drop(watch);
                result
            })
            .unwrap_err();
        assert_eq!(err.class(), ErrorClass::Cancelled, "{err}");
    });
    tx.commit().unwrap();
    assert_eq!(count(conn), 1);
    statements_run_after_a_watch(conn);
}

/// A deadline that passes while short statements run and finish: a cancel
/// request sent for one that finished first is never left over for the
/// statements after the watch (PostgreSQL delivers it asynchronously).
fn a_watch_leaves_no_cancel_for_later_statements(conn: &Conn) {
    let short = conn.dialect().pick(
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 20000) \
         SELECT count(*) FROM c",
        "SELECT count(*) FROM (SELECT pg_sleep(0.03)) s",
    );
    for round in 0..12u64 {
        let watch = conn
            .watch(std::time::Duration::from_millis(5 * round), None)
            .unwrap();
        for _ in 0..3 {
            match conn.query_row(short, (), |r| r.get::<i64>(0)) {
                Ok(_) => {}
                Err(e) => assert_eq!(e.class(), ErrorClass::Cancelled, "{e}"),
            }
        }
        drop(watch);
        let one: i64 = conn
            .query_row("SELECT 1", (), |r| r.get(0))
            .unwrap_or_else(|e| panic!("round {round}: {e}"));
        assert_eq!(one, 1);
    }
    statements_run_after_a_watch(conn);
}

fn statements_and_built_parameter_lists(conn: &Conn) {
    setup(conn);
    let tx = conn.write().unwrap();
    {
        let mut insert = tx
            .prepare_cached("INSERT INTO people (email, score) VALUES (?1, ?2)")
            .unwrap();
        for (email, score) in [("a@x", 1i64), ("b@x", 2), ("c@x", 3)] {
            insert.execute(params![email, score]).unwrap();
        }
    }
    tx.commit().unwrap();
    let values = [Value::Integer(2), Value::Text("zzz".into())];
    let mut select = conn
        .prepare("SELECT email FROM people WHERE score >= ? AND email < ? ORDER BY email")
        .unwrap();
    let emails = select
        .query_map(wemailit_sql::params_from_iter(values.iter()), |r| {
            r.get::<String>(0)
        })
        .unwrap()
        .collect::<wemailit_sql::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(emails, ["b@x", "c@x"]);
    let none = select.query_opt(wemailit_sql::params_from_iter(values.iter().rev()), |r| {
        r.get::<String>(0)
    });
    // Text into the integer comparison and back: no row on SQLite (an
    // integer is less than any text); on PostgreSQL the client refuses to
    // bind text to the int8 parameter before anything is sent (no SQLSTATE,
    // class Other).
    match conn.dialect() {
        Dialect::Sqlite => assert!(matches!(none, Ok(None)), "{none:?}"),
        Dialect::Postgres => {
            let err = none.unwrap_err();
            assert_eq!(err.class(), ErrorClass::Other, "{err}");
            assert_eq!(err.sqlstate(), None, "{err}");
            assert!(
                err.to_string()
                    .contains("a text value cannot be bound to PostgreSQL type int8"),
                "{err}"
            );
        }
    }
}

fn setup(conn: &Conn) {
    let d = conn.dialect();
    let sql = format!(
        "CREATE TABLE people (
            id {id},
            email TEXT NOT NULL UNIQUE,
            flagged {flag} NOT NULL DEFAULT 0 CHECK (flagged IN (0, 1)),
            active {boolean},
            score BIGINT,
            small {small},
            data {blob},
            note TEXT
        )",
        id = d.pick(
            "INTEGER PRIMARY KEY",
            "BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY"
        ),
        flag = d.pick("INTEGER", "SMALLINT"),
        boolean = d.pick("INTEGER", "BOOLEAN"),
        small = d.pick("INTEGER", "SMALLINT"),
        blob = d.pick("BLOB", "BYTEA"),
    );
    conn.batch(&sql).unwrap();
}

fn add(conn: &Conn, email: &str, score: i64) -> i64 {
    conn.query_row(
        "INSERT INTO people (email, score) VALUES (?1, ?2) RETURNING id",
        params![email, score],
        |r| r.get(0),
    )
    .unwrap()
}

fn count(conn: &Conn) -> i64 {
    conn.query_row("SELECT count(*) FROM people", (), |r| r.get(0))
        .unwrap()
}

fn crud_round_trip(conn: &Conn) {
    setup(conn);
    let a = add(conn, "a@example.org", 10);
    let b = add(conn, "b@example.org", 20);
    assert!(b > a);

    let email: String = conn
        .query_row("SELECT email FROM people WHERE id = ?1", params![b], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(email, "b@example.org");

    let missing: Option<String> = conn
        .query_opt(
            "SELECT email FROM people WHERE id = ?1",
            params![b + 100],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(missing, None);

    let all: Vec<(i64, String, Option<i64>)> = conn
        .query_map("SELECT id, email, score FROM people ORDER BY id", (), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(
        all,
        vec![
            (a, "a@example.org".into(), Some(10)),
            (b, "b@example.org".into(), Some(20))
        ]
    );

    let changed = conn
        .execute("UPDATE people SET score = score + 1", ())
        .unwrap();
    assert_eq!(changed, 2);
    let changed = conn
        .execute("DELETE FROM people WHERE id = ?", params![a])
        .unwrap();
    assert_eq!(changed, 1);
    assert_eq!(count(conn), 1);

    let mut seen = Vec::new();
    conn.query_each("SELECT score FROM people", (), |r| {
        seen.push(r.get::<i64>(0)?);
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, vec![21]);
}

fn placeholder_styles(conn: &Conn) {
    setup(conn);
    add(conn, "a@example.org", 5);
    // Bare `?` in order, and `?N` reused.
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM people WHERE email = ? AND score = ?",
            params!["a@example.org", 5],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM people WHERE score = ?1 OR score + 1 = ?1 OR email = '?1'",
            params![5],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    // Wrong parameter counts fail on both back ends.
    assert!(conn
        .query_row("SELECT count(*) FROM people WHERE score = ?1", (), |r| r
            .get::<i64>(0))
        .is_err());
}

fn lenient_integers_and_booleans(conn: &Conn) {
    setup(conn);
    conn.execute(
        "INSERT INTO people (email, flagged, active, score, small) VALUES (?1, ?2, ?3, ?4, ?5)",
        params!["x@example.org", true, 1, u32::MAX, 7u16],
    )
    .unwrap();
    let row: (i64, bool, bool, i64, u32, u16, i32) = conn
        .query_row(
            "SELECT flagged, flagged, active, active, score, small, small FROM people",
            (),
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(row, (1, true, true, 1, u32::MAX, 7, 7));

    // A bool binds to the integer flag column, an integer to the boolean one.
    conn.execute(
        "UPDATE people SET flagged = ?1, active = ?2",
        params![false, 0],
    )
    .unwrap();
    let (flag, active): (bool, Option<bool>) = conn
        .query_row("SELECT flagged, active FROM people", (), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((flag, active), (false, Some(false)));

    // 0/1 literals in SQL stay portable for the engine's integer flags.
    let n: i64 = conn
        .query_row("SELECT count(*) FROM people WHERE flagged = 0", (), |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);

    // Reading a value into a too-small type is an error, not a wrap.
    let err = conn
        .query_row("SELECT score FROM people", (), |r| r.get::<u16>(0))
        .unwrap_err();
    assert!(matches!(err, Error::Column { index: 0, .. }), "{err}");
}

fn blobs_and_text(conn: &Conn) {
    setup(conn);
    let bytes: Vec<u8> = (0..=255u8).chain([0, 0xff, 0xfe]).collect();
    let note = "Grüße, 'quoted' \"double\" ?1 $1 -- not a comment 🙂";
    conn.execute(
        "INSERT INTO people (email, data, note) VALUES (?1, ?2, ?3)",
        params!["blob@example.org", bytes, note],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO people (email, data) VALUES (?1, ?2)",
        params!["empty@example.org", b"" as &[u8]],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO people (email, data) VALUES (?1, ?2)",
        params!["null@example.org", None::<Vec<u8>>],
    )
    .unwrap();

    let (data, text): (Vec<u8>, String) = conn
        .query_row(
            "SELECT data, note FROM people WHERE email = ?1",
            params!["blob@example.org"],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(data, bytes);
    assert_eq!(text, note);
    let empty: Option<Vec<u8>> = conn
        .query_row(
            "SELECT data FROM people WHERE email = ?1",
            params!["empty@example.org"],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(empty, Some(Vec::new()));
    let null: Option<Vec<u8>> = conn
        .query_row(
            "SELECT data FROM people WHERE email = ?1",
            params!["null@example.org"],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(null, None);
}

fn dynamic_values(conn: &Conn) {
    setup(conn);
    let values = vec![
        Value::Text("d@example.org".into()),
        Value::Integer(3),
        Value::Null,
    ];
    conn.execute(
        "INSERT INTO people (email, score, note) VALUES (?1, ?2, ?3)",
        &values,
    )
    .unwrap();
    let back: Vec<Value> = conn
        .query_row("SELECT email, score, note FROM people", (), |r| {
            Ok(vec![r.get(0)?, r.get(1)?, r.get(2)?])
        })
        .unwrap();
    assert_eq!(back, values);
}

fn integer_lists(conn: &Conn) {
    setup(conn);
    let a = add(conn, "a@example.org", 1);
    let _b = add(conn, "b@example.org", 2);
    let c = add(conn, "c@example.org", 3);
    let sql = format!(
        "SELECT email FROM people WHERE {} ORDER BY id",
        conn.dialect()
            .pick("id IN (SELECT value FROM json_each(?1))", "id = ANY(?1)")
    );
    let found: Vec<String> = conn
        .query_map(&sql, params![vec![c, a]], |r| r.get(0))
        .unwrap();
    assert_eq!(
        found,
        vec!["a@example.org".to_owned(), "c@example.org".to_owned()]
    );
    let none: Vec<String> = conn
        .query_map(&sql, params![Vec::<i64>::new()], |r| r.get(0))
        .unwrap();
    assert_eq!(none, Vec::<String>::new());
}

fn transactions_roll_back_on_drop(conn: &Conn) {
    setup(conn);
    {
        let tx = conn.write().unwrap();
        add(&tx, "gone@example.org", 1);
        assert!(conn.in_transaction());
        assert!(matches!(conn.write(), Err(Error::NestedTransaction)));
        assert!(matches!(tx.read(), Err(Error::NestedTransaction)));
        // Dropped without commit.
    }
    assert!(!conn.in_transaction());
    assert_eq!(count(conn), 0);

    let tx = conn.write().unwrap();
    add(&tx, "kept@example.org", 1);
    tx.commit().unwrap();
    assert_eq!(count(conn), 1);

    let tx = conn.write().unwrap();
    add(&tx, "rolled@example.org", 1);
    tx.rollback().unwrap();
    assert_eq!(count(conn), 1);

    let tx = conn
        .write_immediate(wemailit_sql::lock_key("wemailit.test"))
        .unwrap();
    add(&tx, "immediate@example.org", 1);
    tx.commit().unwrap();
    assert_eq!(count(conn), 2);

    let tx = conn.read().unwrap();
    tx.set_statement_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(count(&tx), 2);
    drop(tx);
    assert_eq!(count(conn), 2);
}

fn read_transactions_refuse_writes(conn: &Conn) {
    setup(conn);
    add(conn, "a@example.org", 1);
    let tx = conn.read().unwrap();
    let err = tx.execute("DELETE FROM people", ()).unwrap_err();
    assert_eq!(err.class(), ErrorClass::ReadOnly, "{err}");
    if conn.dialect() == Dialect::Postgres {
        assert_eq!(err.sqlstate(), Some("25006"), "{err}");
    }
    // The failed write also makes the read's commit refuse.
    assert!(matches!(tx.commit(), Err(Error::TransactionAborted)));
    // Writes work again once the read ended.
    assert_eq!(conn.execute("DELETE FROM people", ()).unwrap(), 1);
    let tx = conn.read().unwrap();
    assert_eq!(count(&tx), 0);
    tx.commit().unwrap();
    add(conn, "b@example.org", 1);
    assert_eq!(count(conn), 1);
}

fn commit_after_a_failed_statement_is_refused(conn: &Conn) {
    setup(conn);
    add(conn, "a@example.org", 1);
    let tx = conn.write().unwrap();
    add(&tx, "b@example.org", 1);
    let err = tx
        .execute(
            "INSERT INTO people (email) VALUES (?1)",
            params!["a@example.org"],
        )
        .unwrap_err();
    assert!(err.is_constraint(), "{err}");
    // On PostgreSQL a plain COMMIT would answer ROLLBACK without an error;
    // the adapter says so instead, on both back ends.
    let err = tx.commit().unwrap_err();
    assert!(matches!(err, Error::TransactionAborted), "{err}");
    assert!(!conn.in_transaction());
    assert_eq!(count(conn), 1, "nothing of the failed transaction is kept");

    // A failed prepare (a syntax error) counts too.
    let tx = conn.write().unwrap();
    add(&tx, "c@example.org", 1);
    assert!(tx.execute("INSERT INTO nowhere VALUES (1)", ()).is_err());
    assert!(matches!(tx.commit(), Err(Error::TransactionAborted)));
    assert_eq!(count(conn), 1);

    // Client-side refusals never reached the server and do not count.
    let tx = conn.write().unwrap();
    add(&tx, "d@example.org", 1);
    assert!(tx
        .execute("INSERT INTO people (email) VALUES (?1)", ())
        .is_err());
    assert!(tx
        .execute("INSERT INTO people (email) VALUES (?1)", params![u64::MAX])
        .is_err());
    tx.commit().unwrap();
    assert_eq!(count(conn), 2);
}

fn savepoints_undo_one_statement(conn: &Conn) {
    setup(conn);
    add(conn, "a@example.org", 1);
    let tx = conn.write().unwrap();
    add(&tx, "b@example.org", 1);
    // The SQLite habit "try the insert, ignore a unique violation".
    let err = tx
        .savepoint(|sp| {
            sp.execute(
                "INSERT INTO people (email) VALUES (?1)",
                params!["a@example.org"],
            )
        })
        .unwrap_err();
    assert!(err.is_constraint(), "{err}");
    // The transaction is still usable and commits what succeeded.
    add(&tx, "c@example.org", 1);
    // A savepoint that succeeds keeps its work; savepoints nest.
    let n = tx
        .savepoint(|sp| {
            add(sp, "d@example.org", 1);
            let inner = sp.savepoint(|sp2| {
                add(sp2, "e@example.org", 1);
                sp2.execute(
                    "INSERT INTO people (email) VALUES (?1)",
                    params!["e@example.org"],
                )
            });
            assert!(inner.unwrap_err().is_constraint());
            Ok(count(sp))
        })
        .unwrap();
    assert_eq!(n, 4, "e was undone by the inner savepoint only");
    // An error swallowed inside a savepoint still undoes it.
    let swallowed = tx.savepoint(|sp| {
        add(sp, "f@example.org", 1);
        let _ = sp.execute(
            "INSERT INTO people (email) VALUES (?1)",
            params!["a@example.org"],
        );
        Ok(())
    });
    assert!(matches!(swallowed, Err(Error::TransactionAborted)));
    tx.commit().unwrap();
    let emails: Vec<String> = conn
        .query_map("SELECT email FROM people ORDER BY email", (), |r| r.get(0))
        .unwrap();
    assert_eq!(
        emails,
        [
            "a@example.org",
            "b@example.org",
            "c@example.org",
            "d@example.org"
        ]
    );
}

fn query_until_stops_early(conn: &Conn) {
    setup(conn);
    let tx = conn.write().unwrap();
    for k in 0..600 {
        tx.execute(
            "INSERT INTO people (email, score) VALUES (?1, ?2)",
            params![format!("{k}@example.org"), k],
        )
        .unwrap();
    }
    tx.commit().unwrap();

    let read = |conn: &Conn, limit: usize| {
        let mut seen = Vec::new();
        conn.query_until(
            "SELECT score FROM people WHERE score >= ?1 ORDER BY score",
            params![0],
            |r| {
                seen.push(r.get::<i64>(0)?);
                // The connection may be used inside the closure.
                let _: i64 = conn.query_row("SELECT 1", (), |r| r.get(0))?;
                Ok(if seen.len() >= limit {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                })
            },
        )
        .unwrap();
        seen
    };
    // Outside a transaction, and inside one (a cursor on PostgreSQL), across
    // more than one fetch batch, and to the end.
    assert_eq!(read(conn, 3), vec![0, 1, 2]);
    let tx = conn.read().unwrap();
    assert_eq!(read(&tx, 300), (0..300).collect::<Vec<i64>>());
    assert_eq!(read(&tx, 1000).len(), 600);
    // Two in a row in the same transaction (the cursor was closed).
    assert_eq!(read(&tx, 1), vec![0]);
    // A later cursor with other columns (a FETCH plan from an earlier cursor
    // must not be reused for it).
    let mut wide = Vec::new();
    tx.query_until("SELECT email, score FROM people ORDER BY score", (), |r| {
        wide.push((r.get::<String>(0)?, r.get::<i64>(1)?));
        Ok(std::ops::ControlFlow::Continue(()))
    })
    .unwrap();
    assert_eq!(wide.len(), 600);
    assert_eq!(wide[599], ("599@example.org".to_owned(), 599));
    assert_eq!(read(&tx, 2), vec![0, 1]);
    tx.commit().unwrap();
}

fn nul_in_text_is_refused_alike(conn: &Conn) {
    setup(conn);
    let err = conn
        .execute(
            "INSERT INTO people (email, note) VALUES (?1, ?2)",
            params!["a@example.org", "bad\0text"],
        )
        .unwrap_err();
    assert!(matches!(err, Error::Param { index: 2, .. }), "{err}");
    assert_eq!(err.class(), ErrorClass::InvalidInput);
    assert!(!err.to_string().contains("bad"), "{err}");
    // NUL in a blob is fine.
    conn.execute(
        "INSERT INTO people (email, data) VALUES (?1, ?2)",
        params!["a@example.org", b"a\0b" as &[u8]],
    )
    .unwrap();
}

fn arrays_and_slices_as_parameter_lists(conn: &Conn) {
    setup(conn);
    add(conn, "a@example.org", 1);
    add(conn, "b@example.org", 2);
    let email = String::from("a@example.org");
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM people WHERE email = ?1",
            [email.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM people WHERE email IN (?, ?)",
            ["a@example.org", "b@example.org"],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2);
    let ids: Vec<i64> = vec![1, 2];
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM people WHERE score IN (?, ?)",
            &ids[..],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2);
    let n: i64 = conn
        .query_row("SELECT count(*) FROM people", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2);
}

fn postgres_placeholder_mistakes_fail_on_both(conn: &Conn) {
    // SQLite accepts these; the debug-build check refuses them on SQLite
    // too, so the SQLite tests catch them.
    if conn.dialect() == Dialect::Sqlite && !cfg!(debug_assertions) {
        return;
    }
    for sql in ["SELECT ?1, ?3", "SELECT ?, ?2", "SELECT ?1 ?? 'k'"] {
        let err = conn
            .query_row(sql, params![1, 2, 3], |r| r.get::<i64>(0))
            .unwrap_err();
        assert!(matches!(err, Error::Placeholder(_)), "{sql}: {err}");
    }
}

fn session_timeouts(conn: &Conn) {
    let short = Some(std::time::Duration::from_millis(200));
    conn.set_statement_timeout(short).unwrap();
    conn.set_lock_timeout(short).unwrap();
    if conn.dialect() == Dialect::Postgres {
        let err = conn
            .query_row("SELECT pg_sleep(5)", (), |r| r.get::<Option<i64>>(0))
            .unwrap_err();
        assert_eq!(err.class(), ErrorClass::Cancelled, "{err}");
    }
    conn.set_statement_timeout(None).unwrap();
    conn.set_lock_timeout(None).unwrap();
    let one: i64 = conn.query_row("SELECT 1", (), |r| r.get(0)).unwrap();
    assert_eq!(one, 1);
}

fn dynamic_sql_does_not_flood_the_statement_cache(conn: &Conn) {
    setup(conn);
    let Some(start) = conn.pg_statement_cache_len() else {
        return; // rusqlite keeps SQLite's cache
    };
    let hot = "SELECT count(*) FROM people WHERE score = ?1";
    for _ in 0..2 {
        let _: i64 = conn.query_row(hot, params![1], |r| r.get(0)).unwrap();
    }
    let cached = conn.pg_statement_cache_len().unwrap();
    assert_eq!(cached, start + 1, "a text run twice is cached");
    // 400 texts built at run time, each run once.
    for k in 0..400 {
        let sql = format!("SELECT count(*) FROM people WHERE score = {k} AND ?1 = 1");
        let _: i64 = conn.query_row(&sql, params![1], |r| r.get(0)).unwrap();
    }
    assert_eq!(conn.pg_statement_cache_len().unwrap(), cached);
    // The hot statement is still prepared: running it prepares nothing.
    let before = conn.pg_prepared_count().unwrap();
    let _: i64 = conn.query_row(hot, params![1], |r| r.get(0)).unwrap();
    assert_eq!(conn.pg_prepared_count().unwrap(), before);
}

fn unique_violation_hides_the_value(conn: &Conn) {
    setup(conn);
    add(conn, "secret-person@example.org", 1);
    let err = conn
        .execute(
            "INSERT INTO people (email, score) VALUES (?1, ?2)",
            params!["secret-person@example.org", 424_242],
        )
        .unwrap_err();
    assert_eq!(err.class(), ErrorClass::Constraint, "{err}");
    assert!(err.is_constraint());
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains("secret-person"), "{shown}");
    assert!(!shown.contains("424242"), "{shown}");
    if conn.dialect() == Dialect::Postgres {
        assert_eq!(err.sqlstate(), Some("23505"));
        assert_eq!(err.constraint(), Some("people_email_key"));
        assert!(shown.contains("unique violation"), "{shown}");
        assert!(!shown.to_lowercase().contains("detail"), "{shown}");
    }
}

fn no_rows(conn: &Conn) {
    setup(conn);
    let err = conn
        .query_row("SELECT id FROM people", (), |r| r.get::<i64>(0))
        .unwrap_err();
    assert_eq!(err.class(), ErrorClass::NoRows);
    let none = conn
        .query_row("SELECT id FROM people", (), |r| r.get::<i64>(0))
        .optional()
        .unwrap();
    assert_eq!(none, None);
}

fn usable_after_a_failed_statement_in_a_transaction(conn: &Conn) {
    setup(conn);
    add(conn, "a@example.org", 1);
    {
        let tx = conn.write().unwrap();
        add(&tx, "b@example.org", 1);
        assert!(tx
            .execute(
                "INSERT INTO people (email) VALUES (?1)",
                params!["a@example.org"]
            )
            .is_err());
    }
    assert_eq!(count(conn), 1);
    add(conn, "c@example.org", 1);
    assert_eq!(count(conn), 2);
}

fn aggregates_read_as_integers(conn: &Conn) {
    setup(conn);
    add(conn, "a@example.org", 4_000_000_000);
    add(conn, "b@example.org", 5);
    conn.execute("UPDATE people SET flagged = 1 WHERE score = 5", ())
        .unwrap();
    // On PostgreSQL SUM(bigint) is NUMERIC; it still reads as i64.
    let (sum, unflagged, flagged_max): (i64, i64, i64) = conn
        .query_row(
            "SELECT SUM(score), COUNT(*) FILTER (WHERE flagged = 0), MAX(flagged) FROM people",
            (),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((sum, unflagged, flagged_max), (4_000_000_005, 1, 1));
    let none: Option<i64> = conn
        .query_row("SELECT SUM(score) FROM people WHERE score < 0", (), |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(none, None);
}

fn batches(conn: &Conn) {
    setup(conn);
    conn.batch(
        "INSERT INTO people (email) VALUES ('one@example.org');
         INSERT INTO people (email) VALUES ('two?@example.org');",
    )
    .unwrap();
    assert_eq!(count(conn), 2);
    conn.batch("CREATE TABLE extra (x BIGINT); DROP TABLE extra;")
        .unwrap();
}
