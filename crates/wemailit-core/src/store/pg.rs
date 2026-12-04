//! Opening the store on PostgreSQL (feature `postgres`): one schema of a
//! server's database, created and migrated by the writer
//! ([`super::pg_schema`]), with read-only connections beside it.
//!
//! The rules of the server's own store (`wemailit-server`'s `store.rs`) apply
//! here too: the schema name is checked before it is put into SQL and may not
//! be one of PostgreSQL's shared schemas; an existing schema is used only
//! when the connecting role owns it and everything in it; migrations run one
//! transaction each under an advisory lock for the schema; a schema newer
//! than this engine is refused. One engine at a time uses a schema: the
//! writer holds a session advisory lock for it for as long as it is
//! connected.

use std::time::Duration;

use wemailit_sql::{params, Conn, OptionalExt, PgConfig};

use super::pg_schema::PG_MIGRATIONS;
use super::{now, Store};
use crate::error::{Error, Result};

/// The schema the server keeps its mail store in, unless configured
/// otherwise.
pub const DEFAULT_MAIL_SCHEMA: &str = "mail";

/// How long a write of the store waits for the schema's write lock (held by
/// a write transaction of the same engine on another connection, which
/// never holds it long, or by someone else's session holding the key).
pub const MAIL_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// PostgreSQL ends a session of the store that sits idle inside a
/// transaction for longer (the store never does on purpose), which releases
/// its locks if the process hangs mid-transaction.
pub const MAIL_IDLE_IN_TRANSACTION_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a writer that opens waits for the schema's single-engine lock
/// before it gives up. When the engine replaces its writer connection, the
/// old session holds the lock until PostgreSQL has ended it (after its
/// running statement, or once it notices the closed socket), which is
/// usually at once and seldom more than a moment; a second engine on the
/// same schema is refused after this wait.
pub const MAIL_INSTANCE_LOCK_WAIT: Duration = Duration::from_secs(3);

/// A table only the mail store has: a schema whose `schema_version` says it
/// is migrated must hold it.
const OWN_TABLE: &str = "message_search";

/// A table only the server's own store (`wemailit-server`) has: the mail
/// store refuses a schema holding it (the two stores share the
/// `schema_version` table name, so one schema for both would confuse them).
pub const SERVER_STORE_TABLE: &str = "server_settings";

fn store_error(message: impl Into<String>) -> Error {
    Error::Store(message.into())
}

/// The store's schema in `config`, checked: [`wemailit_sql::validate_schema_name`],
/// and not `public` or `information_schema` (where other roles may have
/// created objects).
fn schema_of(config: &PgConfig) -> Result<String> {
    let schema = config
        .schema()
        .ok_or_else(|| store_error("no database schema configured for the mail store"))?;
    check_schema_name(schema)?;
    Ok(schema.to_owned())
}

/// The checks of [`schema_of`] on a schema name.
pub(super) fn check_schema_name(schema: &str) -> Result<()> {
    wemailit_sql::validate_schema_name(schema)?;
    if matches!(schema, "public" | "information_schema") {
        return Err(store_error(format!(
            "the mail store cannot go into the shared schema \"{schema}\"; give it a schema of \
             its own (default {DEFAULT_MAIL_SCHEMA})"
        )));
    }
    Ok(())
}

/// The store's settings for its connections.
fn store_config(config: &PgConfig) -> PgConfig {
    config
        .clone()
        .with_lock_timeout(Some(MAIL_LOCK_TIMEOUT))
        .with_idle_in_transaction_timeout(Some(MAIL_IDLE_IN_TRANSACTION_TIMEOUT))
}

/// The PostgreSQL migration that makes `calendar_transfers_one_open`
/// (SQLite migration 27).
const ONE_OPEN_TRANSFER_PG_VERSION: i64 = 6;

pub(super) fn known_version() -> Result<i64> {
    i64::try_from(PG_MIGRATIONS.len()).map_err(|_| store_error("too many migrations"))
}

/// The schema version (0 when the version table is empty).
fn schema_version(conn: &Conn) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )?)
}

/// Whether the schema exists and, if so, whether the connecting role owns it.
fn schema_owner_is_me(conn: &Conn, schema: &str) -> Result<Option<bool>> {
    Ok(conn
        .query_row(
            "SELECT nspowner = (SELECT oid FROM pg_roles WHERE rolname = current_user)
               FROM pg_namespace WHERE nspname::text = ?1",
            params![schema],
            |r| r.get(0),
        )
        .optional()?)
}

/// How many tables, sequences, views or functions in the schema the
/// connecting role does not own.
fn objects_owned_by_others(conn: &Conn, schema: &str) -> Result<i64> {
    Ok(conn.query_row(
        "WITH me AS (SELECT oid FROM pg_roles WHERE rolname = current_user),
              ns AS (SELECT oid FROM pg_namespace WHERE nspname::text = ?1)
         SELECT (SELECT count(*) FROM pg_class c
                  WHERE c.relnamespace = (SELECT oid FROM ns)
                    AND c.relowner <> (SELECT oid FROM me))
              + (SELECT count(*) FROM pg_proc p
                  WHERE p.pronamespace = (SELECT oid FROM ns)
                    AND p.proowner <> (SELECT oid FROM me))",
        params![schema],
        |r| r.get(0),
    )?)
}

/// Whether the schema holds a table (or partitioned table) named `table`.
fn holds_table(conn: &Conn, schema: &str, table: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname::text = ?1 AND c.relname::text = ?2 AND c.relkind IN ('r', 'p'))",
        params![schema, table],
        |r| r.get(0),
    )?)
}

/// Refuses a schema that holds the server's own store, or a version table
/// that is not the mail store's (security review A-L1): both stores keep a
/// `schema_version`, and one schema for both would make each read the
/// other's version.
fn check_schema_is_the_mail_stores(conn: &Conn, schema: &str, version: i64) -> Result<()> {
    if holds_table(conn, schema, SERVER_STORE_TABLE)? {
        return Err(store_error(format!(
            "the database schema \"{schema}\" holds the WeMailIt server's own data; the mail \
             store needs a schema of its own (default {DEFAULT_MAIL_SCHEMA})"
        )));
    }
    if version > 0 && !holds_table(conn, schema, OWN_TABLE)? {
        return Err(store_error(format!(
            "the database schema \"{schema}\" has a schema_version table but not the mail \
             store's tables; the mail store needs a schema of its own (default \
             {DEFAULT_MAIL_SCHEMA})"
        )));
    }
    Ok(())
}

/// The transaction advisory key the migrations of `schema` run under (and
/// the import of an old `mail.db` into it, in `wemailit-server`). The name
/// must have passed [`schema_of`] or [`wemailit_sql::validate_schema_name`].
pub(super) fn migrate_lock_key(schema: &str) -> i64 {
    wemailit_sql::lock_key(&format!("wemailit.mail.migrate/{schema}"))
}

/// Inside a transaction holding [`migrate_lock_key`]: creates the schema
/// when it does not exist, refuses one that another role owns (or that
/// holds objects another role owns, or the server's own store), creates the
/// version table if needed, and returns the schema's version (0: nothing
/// set up yet). The name must have been checked ([`schema_of`]).
pub(super) fn prepare_schema(tx: &Conn, schema: &str) -> Result<i64> {
    match schema_owner_is_me(tx, schema)? {
        // Checked by `schema_of`: nothing from outside reaches the SQL
        // unvalidated.
        None => tx.batch(&format!("CREATE SCHEMA \"{schema}\""))?,
        Some(true) => {}
        Some(false) => {
            return Err(store_error(format!(
                "the database schema \"{schema}\" belongs to another role; the mail store \
                 only uses a schema its own database user owns"
            )))
        }
    }
    let others = objects_owned_by_others(tx, schema)?;
    if others != 0 {
        return Err(store_error(format!(
            "the database schema \"{schema}\" holds {others} tables or functions that \
             belong to another role; the mail store only uses a schema whose contents its \
             own database user owns"
        )));
    }
    tx.batch(&format!(
        "CREATE TABLE IF NOT EXISTS \"{schema}\".schema_version (
             version INT PRIMARY KEY,
             applied_at BIGINT NOT NULL
         );"
    ))?;
    let version = schema_version(tx)?;
    check_schema_is_the_mail_stores(tx, schema, version)?;
    Ok(version)
}

/// Creates the schema (only when it does not exist: `CREATE SCHEMA` needs
/// the database's `CREATE` privilege even with `IF NOT EXISTS`) and its
/// version table if needed, then applies the missing migrations, each in one
/// transaction under an advisory lock for the schema.
fn migrate(conn: &Conn, schema: &str) -> Result<()> {
    let lock = migrate_lock_key(schema);
    let known = known_version()?;
    loop {
        let tx = conn.write_immediate(lock)?;
        let version = prepare_schema(&tx, schema)?;
        if version > known {
            return Err(store_error(format!(
                "the mail store's database schema has version {version}, newer than this \
                 engine ({known}); upgrade WeMailIt"
            )));
        }
        if version == known {
            tx.commit()?;
            return Ok(());
        }
        let parts = usize::try_from(version)
            .ok()
            .and_then(|v| PG_MIGRATIONS.get(v))
            .ok_or_else(|| store_error("no such migration"))?;
        if version + 1 == ONE_OPEN_TRANSFER_PG_VERSION {
            super::calendar_transfer::check_no_open_duplicates(&tx)?;
        }
        // The same step as the import of an old mail.db runs
        // (`import_desc::apply_later_migrations`, before any row is loaded:
        // the old file's copy passed SQLite migration 27's check first).
        wemailit_sql::apply_migration(&tx, parts, version + 1, now())?;
        tx.commit()?;
        tracing::info!(
            version = version + 1,
            "applied mail store migration (PostgreSQL)"
        );
    }
}

/// Checks that the schema is at this engine's version (a reader, or a
/// writer connecting again: a newer engine may have migrated it meanwhile).
fn check_version(conn: &Conn) -> Result<()> {
    let version = schema_version(conn)?;
    let known = known_version()?;
    if version != known {
        return Err(store_error(format!(
            "the mail store's database schema has version {version}, but this engine needs \
             {known}; another version of WeMailIt changed it"
        )));
    }
    Ok(())
}

impl Store {
    /// Opens the store in the schema `config` names on PostgreSQL, creating
    /// and migrating it as needed: the writer connection. It holds the
    /// schema's single-engine lock while it is connected; another engine on
    /// the same schema is refused. Must not run on an async runtime worker
    /// thread (the adapter's thread rule).
    ///
    /// # Errors
    ///
    /// Database errors, no or a shared schema in `config`, a schema newer
    /// than this engine, a schema or contents owned by another role, or
    /// another engine using the schema.
    pub fn open_postgres(config: &PgConfig) -> Result<Self> {
        let schema = schema_of(config)?;
        let config = store_config(config);
        let conn = Conn::connect(&config)?;
        let instance = wemailit_sql::lock_key(&format!("wemailit.mail.instance/{schema}"));
        // Waits a moment: this engine's own previous connection may still be
        // closing (code review M2).
        let deadline = std::time::Instant::now() + MAIL_INSTANCE_LOCK_WAIT;
        while !conn.try_advisory_lock(instance)? {
            if std::time::Instant::now() >= deadline {
                return Err(store_error(format!(
                    "the mail store's database schema \"{schema}\" is in use by another \
                     connection: another WeMailIt server, or a connection of this one that is \
                     still closing; only one server may use it at a time (if no other server \
                     runs, try again in a minute)"
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Engines starting at once take turns for the migration.
        conn.set_lock_timeout(Some(wemailit_sql::DEFAULT_LOCK_TIMEOUT))?;
        migrate(&conn, &schema)?;
        conn.set_lock_timeout(Some(MAIL_LOCK_TIMEOUT))?;
        Self::init_conn(conn)
    }

    /// Connects a read-only connection to the already migrated store in the
    /// schema `config` names. Same thread rule as [`Store::open_postgres`].
    ///
    /// # Errors
    ///
    /// Database errors, or a schema not at this engine's version.
    pub fn open_postgres_reader(config: &PgConfig) -> Result<Self> {
        schema_of(config)?;
        let conn = Conn::connect(&store_config(config))?;
        conn.batch("SET default_transaction_read_only = on")?;
        check_version(&conn)?;
        Ok(Self::from_conn(conn))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use wemailit_sql::testing::TestDb;

    use super::{Store, MAIL_INSTANCE_LOCK_WAIT};

    /// Code review M2: a second engine on the schema is refused after the
    /// wait, with wording that also names a connection still closing; a
    /// writer whose previous connection closes during the wait opens.
    #[test]
    fn the_instance_lock_waits_a_moment_then_refuses() {
        let Some(t) = TestDb::or_skip("pginstancelock") else {
            return;
        };
        let first = Store::open_postgres(&t.config()).unwrap();
        let started = Instant::now();
        let Err(err) = Store::open_postgres(&t.config()) else {
            panic!("a second engine opened the same schema");
        };
        assert!(started.elapsed() >= MAIL_INSTANCE_LOCK_WAIT, "{err}");
        let err = err.to_string();
        assert!(err.contains("is in use by another connection"), "{err}");
        assert!(err.contains("still closing"), "{err}");

        // The first closes a moment after the second starts waiting.
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            drop(first);
        });
        let second = Store::open_postgres(&t.config());
        closer.join().unwrap();
        assert!(second.is_ok(), "{:?}", second.err());
    }

    /// Security review A-L1: the mail store refuses a schema holding the
    /// server's own store, and a version table of something else.
    #[test]
    fn the_mail_store_refuses_a_schema_that_is_not_its_own() {
        let Some(t) = TestDb::or_skip("pgnotmine") else {
            return;
        };
        t.connect()
            .unwrap()
            .batch("CREATE TABLE server_settings (id INT)")
            .unwrap();
        let err = Store::open_postgres(&t.config()).err().unwrap().to_string();
        assert!(
            err.contains("holds the WeMailIt server's own data"),
            "{err}"
        );

        let other = t.another("pgnotmine2").unwrap();
        other
            .connect()
            .unwrap()
            .batch(
                "CREATE TABLE schema_version (version INT PRIMARY KEY, applied_at BIGINT NOT NULL);
                 INSERT INTO schema_version VALUES (3, 0)",
            )
            .unwrap();
        let err = Store::open_postgres(&other.config())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("not the mail store's tables"), "{err}");

        // Its own schema opens again.
        let own = t.another("pgnotmine3").unwrap();
        drop(Store::open_postgres(&own.config()).unwrap());
        drop(Store::open_postgres(&own.config()).unwrap());
    }
}
