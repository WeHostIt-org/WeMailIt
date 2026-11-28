//! Test databases (feature `test-support`, for tests only).
//!
//! A [`TestDb`] is one freshly created PostgreSQL schema, named
//! `t<unix seconds>_<pid>_<counter>_<label>`, dropped (with `CASCADE`) when
//! the `TestDb` drops. The first `TestDb` of a process also drops `t…`
//! schemas older than six hours, left behind by killed test runs.
//!
//! Settings come from the environment:
//!
//! | Variable | Meaning |
//! |---|---|
//! | `WEMAILIT_TEST_DATABASE_URL` | `postgres://user@host:port/db?sslmode=disable` |
//! | `WEMAILIT_TEST_DATABASE_PASSWORD_FILE` | file with the password (preferred) |
//! | `WEMAILIT_TEST_DATABASE_PASSWORD` | the password itself (CI's throwaway service) |
//! | `WEMAILIT_REQUIRE_PG` | `1`: fail instead of skipping when the URL is unset |
//!
//! `scripts/pg-test.ps1` (or `.sh`) starts a local server and prints the
//! first two.

#![allow(clippy::missing_panics_doc)] // test helpers panic on purpose

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zeroize::Zeroizing;

use crate::{validate_schema_name, Conn, PgConfig, Result};

/// The test database URL variable.
pub const URL_VAR: &str = "WEMAILIT_TEST_DATABASE_URL";
/// The test database password file variable.
pub const PASSWORD_FILE_VAR: &str = "WEMAILIT_TEST_DATABASE_PASSWORD_FILE";
/// The test database password variable (CI only).
pub const PASSWORD_VAR: &str = "WEMAILIT_TEST_DATABASE_PASSWORD";
/// Set to `1` to make PostgreSQL tests fail instead of skipping.
pub const REQUIRE_VAR: &str = "WEMAILIT_REQUIRE_PG";

/// Schemas older than this are removed as stale (long enough that a slow
/// concurrent run on a shared server keeps its live schemas).
const STALE: Duration = Duration::from_hours(6);

static COUNTER: AtomicU32 = AtomicU32::new(0);
static CLEANUP: Once = Once::new();

/// True when `WEMAILIT_REQUIRE_PG=1`.
pub fn required() -> bool {
    std::env::var(REQUIRE_VAR).is_ok_and(|v| v.trim() == "1")
}

/// The base configuration from the environment (no schema), or `None` when
/// `WEMAILIT_TEST_DATABASE_URL` is unset or empty.
pub fn base_config() -> Option<Result<PgConfig>> {
    let url = std::env::var(URL_VAR)
        .ok()
        .filter(|u| !u.trim().is_empty())?;
    Some((|| {
        let mut config = PgConfig::from_url(&url)?.with_application_name("wemailit-test");
        if let Some(file) = std::env::var_os(PASSWORD_FILE_VAR).filter(|f| !f.is_empty()) {
            config = config.with_password_file(file)?;
        } else if let Ok(password) = std::env::var(PASSWORD_VAR) {
            config = config.with_password(Zeroizing::new(password));
        }
        Ok(config)
    })())
}

/// Runs `f` on a fresh plain thread, so it is safe to call from anywhere,
/// including inside an async test (the PostgreSQL client must not run on an
/// async worker thread).
pub fn off_runtime<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| match s.spawn(f).join() {
        Ok(v) => v,
        Err(panic) => std::panic::resume_unwind(panic),
    })
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The creation time encoded in a test schema name, if it is one.
fn schema_time(name: &str) -> Option<u64> {
    let rest = name.strip_prefix('t')?;
    let mut parts = rest.splitn(4, '_');
    let secs: u64 = parts.next()?.parse().ok()?;
    let _pid: u32 = parts.next()?.parse().ok()?;
    let _n: u32 = parts.next()?.parse().ok()?;
    Some(secs)
}

/// Drops `t…` test schemas created more than six hours ago.
///
/// # Errors
///
/// Database errors.
pub fn drop_stale_schemas(base: &PgConfig) -> Result<usize> {
    drop_schemas_older_than(base, now_secs().saturating_sub(STALE.as_secs()))
}

/// Drops every `t…` test schema created at or before `cutoff` (Unix
/// seconds); `u64::MAX` drops them all.
///
/// # Errors
///
/// Database errors.
pub fn drop_schemas_older_than(base: &PgConfig, cutoff: u64) -> Result<usize> {
    off_runtime(|| {
        let conn = Conn::connect(base)?;
        let names: Vec<String> = conn.query_map(
            "SELECT nspname FROM pg_namespace WHERE nspname LIKE 't%' ORDER BY nspname",
            (),
            |r| r.get(0),
        )?;
        let mut dropped = 0;
        for name in names {
            if schema_time(&name).is_some_and(|t| t <= cutoff)
                && validate_schema_name(&name).is_ok()
            {
                conn.batch(&format!("DROP SCHEMA IF EXISTS \"{name}\" CASCADE"))?;
                dropped += 1;
            }
        }
        Ok(dropped)
    })
}

/// One throwaway PostgreSQL schema.
#[derive(Debug)]
pub struct TestDb {
    base: PgConfig,
    schema: String,
}

impl TestDb {
    /// A new schema for test `label`, or `None` (after printing `SKIPPED`)
    /// when no test database is configured. Panics when
    /// `WEMAILIT_REQUIRE_PG=1` and none is configured, or when the database
    /// cannot be reached.
    pub fn or_skip(label: &str) -> Option<Self> {
        match base_config() {
            None if required() => panic!(
                "{label}: {URL_VAR} is not set but {REQUIRE_VAR}=1; start a test server with \
                 scripts/pg-test.ps1 (or .sh) and set the variables it prints"
            ),
            None => {
                eprintln!(
                    "SKIPPED {label}: {URL_VAR} is not set (see docs/development.md, Testing With PostgreSQL)"
                );
                None
            }
            Some(Err(e)) => panic!("{label}: bad test database settings: {e}"),
            Some(Ok(base)) => Some(Self::create(base, label).unwrap_or_else(|e| {
                panic!("{label}: cannot create a test schema (is the test server running?): {e}")
            })),
        }
    }

    /// Creates a new schema on the server `base` points at.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn create(base: PgConfig, label: &str) -> Result<Self> {
        let label: String = label
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .take(24)
            .collect();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut schema = format!("t{}_{}_{n}_{label}", now_secs(), std::process::id());
        schema.truncate(63);
        validate_schema_name(&schema)?;
        CLEANUP.call_once(|| {
            if let Err(e) = drop_stale_schemas(&base) {
                eprintln!("could not drop stale test schemas: {e}");
            }
        });
        off_runtime(|| Conn::connect(&base)?.batch(&format!("CREATE SCHEMA \"{schema}\"")))?;
        Ok(Self { base, schema })
    }

    /// Another schema on the same server (for example the server's schema
    /// beside the engine's).
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn another(&self, label: &str) -> Result<Self> {
        Self::create(self.base.clone(), label)
    }

    /// The schema's name.
    pub fn schema(&self) -> &str {
        &self.schema
    }

    /// The configuration for this schema. Its `application_name` is the
    /// schema's name, so the drop can find connections a test leaked.
    pub fn config(&self) -> PgConfig {
        self.base
            .clone()
            .with_schema(&self.schema)
            .with_application_name(&self.schema)
    }

    /// The configuration without a schema (`search_path` left as is).
    pub fn base(&self) -> &PgConfig {
        &self.base
    }

    /// Connects to this schema. The thread rule of [`Conn::connect`] applies.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn connect(&self) -> Result<Conn> {
        Conn::connect(&self.config())
    }
}

impl Drop for TestDb {
    /// Ends the sessions still connected to this schema (a leaked
    /// connection, a background task), then drops it. The drop waits at most
    /// 10 s for locks, so a stuck session cannot hang the test run.
    fn drop(&mut self) {
        let (base, schema) = (&self.base, &self.schema);
        // Never panic here (a test may already be panicking).
        let _ = std::thread::scope(|s| {
            s.spawn(|| {
                if let Ok(conn) = Conn::connect(
                    &base
                        .clone()
                        .with_lock_timeout(Some(Duration::from_secs(10))),
                ) {
                    let _ = conn.query_map(
                        "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity \
                         WHERE application_name = ?1 AND pid <> pg_backend_pid()",
                        [schema.as_str()],
                        |r| r.get::<Option<bool>>(0),
                    );
                    let _ = conn.batch(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"));
                }
            })
            .join()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_times_parse() {
        assert_eq!(schema_time("t1764300000_1234_7_mail"), Some(1_764_300_000));
        assert_eq!(schema_time("t1764300000_1234_7_"), Some(1_764_300_000));
        assert_eq!(schema_time("tables"), None);
        assert_eq!(schema_time("t1_x_1_a"), None);
        assert_eq!(schema_time("mail"), None);
    }
}
