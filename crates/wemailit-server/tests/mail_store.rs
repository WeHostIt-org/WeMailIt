//! The mail engine's store in PostgreSQL: its own schema beside the server's,
//! the refusal to start when an old `mail.db` cannot be imported (the import
//! itself is tested in `mail_import.rs`), one server per mail schema, and mail
//! synced through the API landing in that schema.

mod common;

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD};
use common::{TempDir, TestServer};
use serde_json::json;
use wemailit_server::crypto::Keyring;
use wemailit_server::AppState;

/// Bytes that look like the start of a SQLite file, plus a marker.
const OLD_MAIL_DB: &[u8] = b"SQLite format 3\0 an old mail store of a test; never opened";

/// The test database's password, if one is configured (to check that no
/// error or log line carries it).
fn test_password() -> Option<String> {
    let from_file = std::env::var_os(wemailit_sql::testing::PASSWORD_FILE_VAR)
        .filter(|f| !f.is_empty())
        .and_then(|f| std::fs::read_to_string(f).ok());
    from_file
        .or_else(|| std::env::var(wemailit_sql::testing::PASSWORD_VAR).ok())
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
}

fn assert_no_password(text: &str) {
    if let Some(password) = test_password() {
        assert!(!text.contains(&password), "the database password is shown");
    }
}

/// How many tables the schema has.
fn tables_in(dir: &TempDir, schema: &str) -> i64 {
    let schema = schema.to_owned();
    dir.sql(move |c| {
        c.query_row(
            "SELECT count(*) FROM pg_tables WHERE schemaname::text = ?1",
            [schema.as_str()],
            |r| r.get(0),
        )
        .unwrap()
    })
}

fn keys(dir: &TempDir) -> Keyring {
    Keyring::load(&|_| None, dir.path()).unwrap()
}

/// Log lines written while `f` runs on this thread.
fn logged<T>(f: impl FnOnce() -> T) -> (T, String) {
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let value = {
        let _guard = tracing::subscriber::set_default(subscriber);
        f()
    };
    let text = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    (value, text)
}

#[tokio::test]
async fn the_mail_store_and_the_server_never_share_a_schema() {
    let dir = TempDir::new();
    let server_schema = dir.database().schema().unwrap().to_owned();
    let mut options = dir.options();
    options.mail_schema.clone_from(&server_schema);
    let err = format!("{:#}", AppState::open(options, keys(&dir)).unwrap_err());
    assert!(err.contains("must be different schemas"), "{err}");
    assert!(err.contains(&server_schema), "{err}");
    assert!(err.contains("WEMAILIT_DATABASE_MAIL_SCHEMA"), "{err}");
    // Refused before anything was created in the database.
    assert_eq!(tables_in(&dir, &server_schema), 0);
}

/// An old `mail.db` next to an empty mail schema is imported at start; one
/// that cannot be imported (here: not a database) stops the start with a
/// plain message, and nothing of the mail store changes: the file is left
/// byte for byte with its name, nothing is left beside it, the mail schema
/// stays empty. The server's own schema is set up (its part of the start
/// came first and stays).
#[tokio::test]
async fn an_old_mail_db_that_cannot_be_imported_refuses_and_is_left_alone() {
    let dir = TempDir::new();
    let file = dir.path().join("mail.db");
    std::fs::File::create(&file)
        .unwrap()
        .write_all(OLD_MAIL_DB)
        .unwrap();
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    // The key file is generated first (as `main` does, before the state).
    let keys_now = keys(&dir);
    let before: Vec<String> = names_in(&dir);

    // Without server.db next to it, the administrator states that it does
    // not exist (or the start is refused before any import).
    let mut options = dir.options();
    options.import.without = Some(wemailit_server::import::OldFile::ServerDb);
    let err = format!("{:#}", AppState::open(options, keys_now).unwrap_err());
    assert!(err.contains("cannot import the old mail store"), "{err}");
    assert!(err.contains(dir.mail_schema()), "{err}");
    assert!(
        err.contains("Nothing was changed in the mail store"),
        "{err}"
    );
    assert!(err.contains("the server's own data stays"), "{err}");
    assert!(err.contains("previous version"), "{err}");
    assert_no_password(&err);

    // The file, byte for byte, and nothing beside it (no journal, no rename,
    // no scratch copy).
    assert_eq!(std::fs::read(&file).unwrap(), OLD_MAIL_DB);
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(names_in(&dir), before);
    assert_eq!(tables_in(&dir, dir.mail_schema()), 0);
    assert!(
        tables_in(&dir, dir.database().schema().unwrap()) > 0,
        "the server's own schema is set up before the mail store"
    );

    // Refused again at the next start: nothing was half done.
    let err = format!(
        "{:#}",
        AppState::open(dir.options(), keys(&dir)).unwrap_err()
    );
    assert!(err.contains("cannot import the old mail store"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), OLD_MAIL_DB);
    assert_eq!(tables_in(&dir, dir.mail_schema()), 0);

    // Moved away, the server starts (on an empty mail store).
    std::fs::rename(&file, dir.path().join("mail.db.kept")).unwrap();
    let state = AppState::open(dir.options(), keys(&dir));
    assert!(state.is_ok(), "{:#}", state.err().unwrap());
}

/// The file names in the data directory, sorted.
fn names_in(dir: &TempDir) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn an_old_mail_db_beside_a_mail_schema_in_use_is_noted_once() {
    let dir = {
        let s = TestServer::new();
        s.set_up().await;
        let TestServer { dir, .. } = s;
        dir
    };
    let file = dir.path().join("mail.db");
    std::fs::write(&file, OLD_MAIL_DB).unwrap();

    let (state, logs) = logged(|| AppState::open(dir.options(), keys(&dir)));
    let state = state.unwrap();
    let warnings: Vec<&str> = logs
        .lines()
        .filter(|l| l.contains("an old mail store file is in the data directory"))
        .collect();
    assert_eq!(warnings.len(), 1, "{logs}");
    assert!(warnings[0].contains("WARN"), "{logs}");
    assert!(warnings[0].contains(dir.mail_schema()), "{logs}");
    assert_no_password(&logs);
    assert_eq!(std::fs::read(&file).unwrap(), OLD_MAIL_DB);
    drop(state);
}

#[tokio::test]
async fn mail_synced_through_the_api_lands_in_the_mail_schema() {
    let (fake, s) = mailfake::start().await;
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "inbox")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let conversation = page["items"][0]["id"].as_str().unwrap().to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    let message = conv["messages"][0]["id"].as_str().unwrap().to_owned();
    let r = c
        .get(&format!("/api/v1/mail/messages/{message}/body"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c
        .post(
            &format!("/api/v1/mail/folders/{inbox}/flags"),
            &json!({ "messageIds": [message], "flagged": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["done"], 1, "{}", r.body);

    // The account, the message, its cached body and the flag change are rows
    // of the mail store's schema.
    let (accounts, subject, flagged, bodies, owner) = s.dir.mail_sql(|c| {
        let accounts: i64 = c
            .query_row("SELECT count(*) FROM accounts", [], |r| r.get(0))
            .unwrap();
        let (subject, flagged): (String, bool) = c
            .query_row("SELECT subject, flagged FROM messages", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let bodies: i64 = c
            .query_row("SELECT count(*) FROM message_bodies", [], |r| r.get(0))
            .unwrap();
        let owner: String = c
            .query_row("SELECT owner FROM accounts", [], |r| r.get(0))
            .unwrap();
        (accounts, subject, flagged, bodies, owner)
    });
    assert_eq!(accounts, 1);
    assert_eq!(subject, "Quarterly Numbers");
    assert!(flagged);
    assert_eq!(bodies, 1);
    assert!(owner.starts_with("user:"), "{owner}");
    // And none in the server's own schema.
    let server_schema = s.dir.database().schema().unwrap().to_owned();
    let mail_tables_there: i64 = s.dir.sql(move |c| {
        c.query_row(
            "SELECT count(*) FROM pg_tables WHERE schemaname::text = ?1
               AND tablename IN ('messages', 'accounts', 'message_search')",
            [server_schema.as_str()],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(mail_tables_there, 0);
    assert!(
        !s.dir.path().join("mail.db").exists(),
        "a mail.db was made in the data directory"
    );
    drop(fake);
}

#[tokio::test]
async fn a_second_server_on_the_same_mail_schema_is_refused() {
    let first = TestServer::new();
    let other = TempDir::new();
    let mut options = other.options();
    options.mail_schema = first.dir.mail_schema().to_owned();
    let started = std::time::Instant::now();
    let err = format!("{:#}", AppState::open(options, keys(&other)).unwrap_err());
    assert!(err.contains("cannot open the mail store"), "{err}");
    assert!(err.contains(first.dir.mail_schema()), "{err}");
    assert!(
        err.contains("only one server may use it at a time"),
        "{err}"
    );
    assert_no_password(&err);
    // The bounded wait for the lock (3 s), not the connect or lock timeouts.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );

    // The first server keeps working.
    let r = first.client().get("/api/v1/health").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Once the first has stopped, a server on that schema starts.
    let dir = first.into_dir();
    let mut options = other.options();
    options.mail_schema = dir.mail_schema().to_owned();
    let state = AppState::open(options, keys(&other));
    assert!(state.is_ok(), "{:#}", state.err().unwrap());
}
