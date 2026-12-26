//! Shared test harness: a server on a temporary data directory, driven through the
//! router without a socket, plus a tiny cookie-keeping client.

#![allow(dead_code, clippy::missing_panics_doc)]

pub mod feed_site;
pub mod mailcow_fake;
pub mod mailcowfake;
pub mod mailfake;
#[cfg(unix)]
pub mod read_only;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use wemailit_server::{
    app,
    clock::Clock,
    crypto::{b64url, random_bytes, Keyring},
    AppState, ServerOptions,
};
use wemailit_sql::testing::TestDb;

/// Passwords and secrets used throughout the tests. Distinctive so they can be
/// searched for in responses, logs and database files.
pub const ADMIN_PASSWORD: &str = "Admin-Pa55phrase-Zebra-Kite";
pub const ADMIN_EMAIL: &str = "dana@example.com";
pub const CLIENT_SECRET: &str = "Client-Secret-Value-7f3a9b";
pub const API_KEY: &str = "Mailcow-Api-Key-Value-0c1d2e";
pub const USER_PASSWORD: &str = "User-Pa55phrase-Otter-Lamp";

/// How long the helpers wait for something the server does in the background
/// (an account added at sign-in, a contacts or calendar sync) before failing:
/// on a loaded machine these take seconds, never this long unless broken.
pub const SYNC_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// The request path for a route-table path: `/api/v1` plus the path with every
/// `{param}` replaced by `value`.
pub fn concrete(path: &str, value: &str) -> String {
    let mut out = String::from("/api/v1");
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = rest[open..].find('}').expect("closing brace") + open;
        out.push_str(value);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A server's storage for one test: a temporary data directory (key file) and a
/// pair of throwaway PostgreSQL schemas, one for the server's own data and one
/// for the mail store. All are removed on drop (the server's schema first: its
/// drop also ends the engine's sessions, which carry the same application
/// name); reusing it in a second server simulates a restart.
pub struct TempDir {
    path: PathBuf,
    db: TestDb,
    mail_db: TestDb,
}

/// The test database settings, or a panic that says how to get them: the
/// server keeps its data in PostgreSQL, so its tests cannot run without one.
fn test_database(label: &str) -> TestDb {
    match wemailit_sql::testing::base_config() {
        None => panic!(
            "the server tests need PostgreSQL: start one with scripts/pg-test.ps1 (or .sh) and \
             set the variables it prints (see docs/development.md, Testing With PostgreSQL)"
        ),
        Some(Err(e)) => panic!("bad test database settings: {e}"),
        Some(Ok(base)) => TestDb::create(base, label).unwrap_or_else(|e| {
            panic!("cannot create a test schema (is the test server running?): {e}")
        }),
    }
}

impl TempDir {
    pub fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "wemailit-server-test-{}",
            b64url(&random_bytes::<9>().unwrap())
        ));
        std::fs::create_dir_all(&p).unwrap();
        let db = test_database("server");
        let mail_db = db.another("mail").unwrap_or_else(|e| {
            panic!("cannot create a test schema (is the test server running?): {e}")
        });
        Self {
            path: p,
            db,
            mail_db,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The settings of this server's schema.
    pub fn database(&self) -> wemailit_sql::PgConfig {
        self.db.config()
    }

    /// The name of this server's mail store schema.
    pub fn mail_schema(&self) -> &str {
        self.mail_db.schema()
    }

    /// Server options for this storage: [`ServerOptions::new`] with this
    /// server's schema and mail store schema (never the shared default).
    pub fn options(&self) -> ServerOptions {
        self.options_at(&self.path)
    }

    /// [`Self::options`] with another data directory.
    pub fn options_at(&self, data_dir: &Path) -> ServerOptions {
        let mut options = ServerOptions::new(data_dir, self.database());
        self.mail_schema().clone_into(&mut options.mail_schema);
        options
    }

    /// Runs `f` on a connection of its own to this server's schema (on a plain
    /// thread: safe inside async tests).
    pub fn sql<T: Send>(&self, f: impl FnOnce(&wemailit_sql::Conn) -> T + Send) -> T {
        wemailit_sql::testing::off_runtime(|| f(&self.db.connect().expect("test database")))
    }

    /// Everyone signed in, and confirmed it is them, over 8 hours ago: what still
    /// asks "Confirm It Is You" asks now.
    pub fn signed_in_long_ago(&self) {
        self.sql(|c| {
            c.batch("UPDATE sessions SET confirmed_until = 0, code_confirmed_until = 0")
                .unwrap();
        });
    }

    /// Runs `f` on a connection of its own to this server's mail store schema.
    pub fn mail_sql<T: Send>(&self, f: impl FnOnce(&wemailit_sql::Conn) -> T + Send) -> T {
        wemailit_sql::testing::off_runtime(|| f(&self.mail_db.connect().expect("test database")))
    }

    /// Every value stored in this server's schema, as bytes: text as UTF-8,
    /// binary as is, numbers in decimal. For checks that a secret is stored
    /// nowhere in the clear (what scanning `server.db` did before).
    pub fn db_bytes(&self) -> Vec<u8> {
        schema_bytes(&self.db)
    }

    /// [`Self::db_bytes`] of the mail store's schema (what scanning `mail.db`
    /// did before).
    pub fn mail_db_bytes(&self) -> Vec<u8> {
        schema_bytes(&self.mail_db)
    }
}

/// Every value stored in the schema of `db`, as bytes (see [`TempDir::db_bytes`]).
/// Columns of a type the adapter does not read (the mail store's `tsvector`
/// search documents, made only from text stored beside them) are left out.
fn schema_bytes(db: &TestDb) -> Vec<u8> {
    let schema = db.schema().to_owned();
    wemailit_sql::testing::off_runtime(|| {
        let c = db.connect().expect("test database");
        let tables: Vec<String> = c
            .query_map(
                "SELECT tablename::text FROM pg_tables WHERE schemaname::text = ?1
                  ORDER BY tablename",
                [schema.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        let mut out = Vec::new();
        for table in tables {
            let quoted = table.replace('"', "\"\"");
            c.query_each(&format!("SELECT * FROM \"{quoted}\""), (), |r| {
                for i in 0..r.len() {
                    match r.get_ref(i) {
                        Ok(wemailit_sql::ValueRef::Text(s)) => out.extend_from_slice(s.as_bytes()),
                        Ok(wemailit_sql::ValueRef::Blob(b)) => out.extend_from_slice(b),
                        Ok(wemailit_sql::ValueRef::Integer(n)) => {
                            out.extend_from_slice(n.to_string().as_bytes());
                        }
                        _ => {}
                    }
                    out.push(b'\n');
                }
                Ok(())
            })
            .unwrap();
        }
        out
    })
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// SQLite's journal magic (the first and, after a super-journal name, the
/// last 8 bytes of a rollback journal).
pub const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// Appends to the rollback journal at `journal` the trailer SQLite writes
/// for a transaction over several databases: the name of a "super-journal"
/// (`target`, an absolute path), its length, its checksum and the magic.
/// SQLite, playing such a hot journal back, opens the named file, reads it
/// as a list of journal names and deletes it when none points back.
pub fn name_super_journal(journal: &Path, target: &Path) {
    use std::io::Write as _;
    let name = target.to_str().unwrap().as_bytes().to_vec();
    // SQLite's checksum: the sum of the name's bytes as (signed) chars.
    let sum = name.iter().fold(0u32, |s, b| {
        s.wrapping_add(i32::from(b.cast_signed()).cast_unsigned())
    });
    let mut trailer = Vec::new();
    // The placeholder page number SQLite writes before the name.
    trailer.extend_from_slice(&((0x4000_0000u32 / 4096) + 1).to_be_bytes());
    trailer.extend_from_slice(&name);
    trailer.extend_from_slice(&u32::try_from(name.len()).unwrap().to_be_bytes());
    trailer.extend_from_slice(&sum.to_be_bytes());
    trailer.extend_from_slice(&JOURNAL_MAGIC);
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(journal)
        .unwrap();
    f.write_all(&trailer).unwrap();
}

/// Makes `db` (a SQLite file holding the table `t`) and its `-journal` as a
/// crash in the middle of a large transaction leaves them in `to` (under
/// `name`): the main file holds part of the change, the journal is hot.
pub fn hot_pair(staging: &Path, to: &Path, name: &str) {
    let staged = staging.join(name);
    let conn = wemailit_sql::rusqlite::Connection::open(&staged).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;
         CREATE TABLE t (x TEXT);
         INSERT INTO t VALUES ('committed');
         PRAGMA cache_size = 10;
         BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
         INSERT INTO t SELECT printf('%.300c', 'y') FROM n;",
    )
    .unwrap();
    for suffix in ["", "-journal"] {
        std::fs::copy(
            staging.join(format!("{name}{suffix}")),
            to.join(format!("{name}{suffix}")),
        )
        .unwrap();
    }
    conn.execute_batch("ROLLBACK;").unwrap();
}

pub fn fixture_web_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web")
}

/// A server under test.
pub struct TestServer {
    pub state: AppState,
    pub app: Router,
    pub clock: Clock,
    pub codes: Arc<Mutex<Vec<String>>>,
    pub dir: TempDir,
}

pub struct Builder {
    secure: bool,
    sink_to_log: bool,
    dir: Option<TempDir>,
    public_origin: Option<String>,
    throttle: Option<wemailit_server::throttle::Policies>,
    hash_limits: Option<wemailit_server::password::HashLimits>,
    audit_limits: Option<wemailit_server::store::AuditLimits>,
    trusted_proxies: Option<&'static str>,
    mail: Option<wemailit_server::mail::MailOptions>,
    sso_max_people: Option<u32>,
    mailcow: Option<Arc<dyn wemailit_server::mailcow_control::MailcowControl>>,
    mailcow_limits: Option<wemailit_server::mailcow_control::MailcowLimits>,
    import: Option<wemailit_server::import::StartOptions>,
}

impl Builder {
    /// `WEMAILIT_IMPORT_WITHOUT` and `WEMAILIT_IMPORT_SQLITE_MINUTES`.
    pub fn import(mut self, i: wemailit_server::import::StartOptions) -> Self {
        self.import = Some(i);
        self
    }

    /// How long Mailcow may take (short limits test the timeouts for real).
    pub fn mailcow_limits(mut self, l: wemailit_server::mailcow_control::MailcowLimits) -> Self {
        self.mailcow_limits = Some(l);
        self
    }

    /// Mail engine options (for example test hooks that trust a fake IMAP server).
    pub fn mail(mut self, m: wemailit_server::mail::MailOptions) -> Self {
        self.mail = Some(m);
        self
    }

    pub fn throttle(mut self, p: &wemailit_server::throttle::Policies) -> Self {
        self.throttle = Some(*p);
        self
    }

    pub fn hash_limits(mut self, l: wemailit_server::password::HashLimits) -> Self {
        self.hash_limits = Some(l);
        self
    }

    pub fn audit_limits(mut self, l: wemailit_server::store::AuditLimits) -> Self {
        self.audit_limits = Some(l);
        self
    }

    pub fn trusted_proxies(mut self, list: &'static str) -> Self {
        self.trusted_proxies = Some(list);
        self
    }

    /// A stand-in for People's Mailcow control (see `mailcow_fake::FakeMailcow`);
    /// without it People uses the connection saved on Administration · Mailcow.
    pub fn mailcow(mut self, m: Arc<dyn wemailit_server::mailcow_control::MailcowControl>) -> Self {
        self.mailcow = Some(m);
        self
    }

    /// `WEMAILIT_SSO_MAX_PEOPLE`.
    pub fn sso_max_people(mut self, n: u32) -> Self {
        self.sso_max_people = Some(n);
        self
    }

    pub fn insecure_cookies(mut self) -> Self {
        self.secure = false;
        self
    }

    /// Use the real log sink for setup codes (the log capture test parses them).
    pub fn setup_codes_to_log(mut self) -> Self {
        self.sink_to_log = true;
        self
    }

    pub fn public_origin(mut self, o: &str) -> Self {
        self.public_origin = Some(o.to_owned());
        self
    }

    /// Reuse a data directory (simulates a restart).
    pub fn dir(mut self, dir: TempDir) -> Self {
        self.dir = Some(dir);
        self
    }

    pub fn build(self) -> TestServer {
        let dir = self.dir.unwrap_or_else(TempDir::new);
        let clock = Clock::manual(1_800_000_000);
        let codes = Arc::new(Mutex::new(Vec::new()));
        let mut options = dir.options();
        options.secure_cookies = self.secure;
        options.clock = clock.clone();
        options.public_origin = self.public_origin;
        if let Some(p) = self.throttle {
            options.throttle = p;
        }
        if let Some(l) = self.hash_limits {
            options.hash_limits = l;
        }
        if let Some(l) = self.audit_limits {
            options.audit_limits = l;
        }
        if let Some(t) = self.trusted_proxies {
            options.trusted_proxies = wemailit_server::net::TrustedProxies::parse(t).unwrap();
        }
        if let Some(n) = self.sso_max_people {
            options.sso.max_people = n;
        }
        if let Some(m) = self.mail {
            options.mail = m;
        }
        if let Some(m) = self.mailcow {
            options.people_mailcow = Some(m);
        }
        if let Some(l) = self.mailcow_limits {
            options.mailcow_limits = l;
        }
        if let Some(i) = self.import {
            options.import = i;
        }
        if !self.sink_to_log {
            let c = codes.clone();
            options.setup_code_sink =
                Arc::new(move |code: &str| c.lock().unwrap().push(code.to_owned()));
        }
        // No key configured: the key file is generated in the data directory.
        let keys = Keyring::load(&|_| None, dir.path()).unwrap();
        let state = AppState::open(options, keys).unwrap();
        let app = app(&state, &fixture_web_dir());
        TestServer {
            state,
            app,
            clock,
            codes,
            dir,
        }
    }
}

/// A response, fully read.
#[derive(Debug)]
pub struct Res {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
    /// The body as it came (downloads and ZIPs are binary).
    pub bytes: Vec<u8>,
}

/// The entries of a stored (uncompressed) ZIP, from its central directory:
/// (name, bytes, compression method), in order. Panics on anything that is not
/// a well-formed ZIP.
pub fn zip_entries(zip: &[u8]) -> Vec<(String, Vec<u8>, u16)> {
    let u16_at = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]);
    let u32_at =
        |at: usize| u32::from_le_bytes([zip[at], zip[at + 1], zip[at + 2], zip[at + 3]]) as usize;
    let end = zip.len() - 22;
    assert_eq!(u32_at(end), 0x0605_4b50, "an end of central directory");
    let count = usize::from(u16_at(end + 10));
    let mut at = u32_at(end + 16);
    let mut out = Vec::new();
    for _ in 0..count {
        assert_eq!(u32_at(at), 0x0201_4b50, "a central directory entry");
        let method = u16_at(at + 10);
        let size = u32_at(at + 20);
        let name_len = usize::from(u16_at(at + 28));
        let extra = usize::from(u16_at(at + 30));
        let comment = usize::from(u16_at(at + 32));
        let local = u32_at(at + 42);
        let name = String::from_utf8(zip[at + 46..at + 46 + name_len].to_vec()).unwrap();
        assert_eq!(u32_at(local), 0x0403_4b50, "a local header");
        let local_name = usize::from(u16_at(local + 26));
        let local_extra = usize::from(u16_at(local + 28));
        let data_at = local + 30 + local_name + local_extra;
        out.push((name, zip[data_at..data_at + size].to_vec(), method));
        at += 46 + name_len + extra + comment;
    }
    out
}

impl Res {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    pub fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or_default().to_owned()
    }

    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect()
    }

    pub fn field_errors(&self) -> Vec<String> {
        self.json()["fields"].as_array().map_or_else(Vec::new, |a| {
            a.iter()
                .map(|f| f["field"].as_str().unwrap().to_owned())
                .collect()
        })
    }
}

impl TestServer {
    /// See [`TempDir::signed_in_long_ago`].
    pub fn signed_in_long_ago(&self) {
        self.dir.signed_in_long_ago();
    }

    pub fn builder() -> Builder {
        Builder {
            secure: true,
            sink_to_log: false,
            dir: None,
            public_origin: None,
            throttle: None,
            hash_limits: None,
            audit_limits: None,
            trusted_proxies: None,
            mail: None,
            sso_max_people: None,
            mailcow: None,
            mailcow_limits: None,
            import: None,
        }
    }

    pub fn new() -> Self {
        Self::builder().build()
    }

    /// Stops this server (its state, engine and connections go now) and
    /// returns its storage, for a restart. Only one engine may use a mail
    /// schema at a time, so the old server must be gone before the next opens
    /// (`let TestServer { dir, .. } = s` keeps the rest of `s` alive until
    /// `s` goes out of scope).
    pub fn into_dir(self) -> TempDir {
        let Self {
            state, app, dir, ..
        } = self;
        drop(app);
        drop(state);
        dir
    }

    /// The most recently issued setup code.
    pub fn code(&self) -> String {
        self.codes
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a setup code was issued")
    }

    pub fn client(&self) -> Client<'_> {
        Client {
            server: self,
            cookies: HashMap::new(),
            csrf: None,
            ip: SocketAddr::from(([203, 0, 113, 10], 40000)),
            origin: None,
            log: Vec::new(),
        }
    }

    /// Completes setup with the default configuration and returns the signed-in
    /// administrator's client.
    pub async fn set_up(&self) -> Client<'_> {
        let mut c = self.client();
        c.start_setup(&self.code()).await;
        let r = c.post("/api/v1/setup/complete", &default_setup()).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
        c
    }

    /// Inserts a non-administrator with a local password directly in the database.
    pub async fn add_user(&self, email: &str, password: &str) {
        let phc = self
            .state
            .hasher()
            .hash(
                zeroize::Zeroizing::new(password.to_owned()),
                wemailit_server::password::Lane::Authenticated,
            )
            .await
            .unwrap();
        let email = email.to_owned();
        self.state
            .db()
            .call(move |c| {
                let id = wemailit_server::store::insert_user(
                    c,
                    &wemailit_server::store::NewUser {
                        // Like generated ids, only characters an owner id allows.
                        public_id: &format!("u-{}", email.replace(['@', '.'], "-")),
                        email: &email,
                        name: "Test User",
                        role: wemailit_server::store::Role::User,
                        two_step_setup_required: false,
                    },
                    1,
                )?;
                wemailit_server::store::set_password(c, id, &phc, 1)
            })
            .await
            .unwrap();
    }
}

/// The setup body used by most tests: all three methods on, Mailcow with an API
/// key, one Authentik provider, two-step verification optional and not
/// asked at first sign-in (`tests/two_step.rs` covers the other choices).
pub fn default_setup() -> Value {
    json!({
        "general": { "language": "en-US", "theme": "system" },
        "administrator": {
            "name": "Dana Reyes",
            "email": ADMIN_EMAIL,
            "password": ADMIN_PASSWORD,
            "twoStepAtFirstSignIn": false
        },
        "mailServer": { "kind": "mailcow", "host": "mail.example.com", "apiKey": API_KEY },
        "signInMethods": {
            "localAccounts": { "enabled": true, "twoStepPolicy": "optional" },
            "mailboxLogin": { "enabled": true, "allowedDomains": ["example.com", "@Example.org"] },
            "singleSignOn": {
                "enabled": true,
                "providers": [{
                    "type": "authentik",
                    "buttonName": "Example SSO",
                    "issuer": "https://sso.example.com/application/o/wemailit/",
                    "clientId": "wemailit",
                    "clientSecret": CLIENT_SECRET
                }]
            }
        }
    })
}

/// A client with a cookie jar and CSRF token.
pub struct Client<'a> {
    pub server: &'a TestServer,
    pub cookies: HashMap<String, String>,
    pub csrf: Option<String>,
    pub ip: SocketAddr,
    pub origin: Option<String>,
    /// Every response seen (for secret-leak checks).
    pub log: Vec<String>,
}

impl Client<'_> {
    pub async fn send(
        &mut self,
        method: Method,
        uri: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
    ) -> Res {
        let body = body.map(|v| ("application/json", serde_json::to_vec(v).unwrap()));
        self.send_bytes(method, uri, body, extra).await
    }

    /// [`Client::send`] with a body of any type (a calendar file).
    pub async fn send_bytes(
        &mut self,
        method: Method,
        uri: &str,
        body: Option<(&str, Vec<u8>)>,
        extra: &[(&str, &str)],
    ) -> Res {
        let mut req = Request::builder().method(method.clone()).uri(uri);
        if !extra.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
            req = req.header(header::HOST, "webmail.example.com");
        }
        if !self.cookies.is_empty() {
            let c: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            req = req.header(header::COOKIE, c.join("; "));
        }
        if method != Method::GET {
            if let Some(t) = &self.csrf {
                req = req.header("x-csrf-token", t);
            }
        }
        if let Some(o) = &self.origin {
            req = req.header(header::ORIGIN, o);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let body = match body {
            Some((content_type, bytes)) => {
                req = req.header(header::CONTENT_TYPE, content_type);
                Body::from(bytes)
            }
            None => Body::empty(),
        };
        let mut req = req.body(body).unwrap();
        req.extensions_mut().insert(ConnectInfo(self.ip));
        let res = self.server.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        // Downloads (pictures) may be binary: keep them readable, lossily.
        let body = String::from_utf8_lossy(&bytes).into_owned();
        for sc in headers.get_all(header::SET_COOKIE) {
            let sc = sc.to_str().unwrap();
            let (pair, attrs) = sc.split_once(';').unwrap_or((sc, ""));
            let (k, v) = pair.split_once('=').unwrap();
            if v.is_empty() || attrs.contains("Max-Age=0") {
                self.cookies.remove(k);
            } else {
                self.cookies.insert(k.to_owned(), v.to_owned());
            }
        }
        let mut h = String::new();
        for (k, v) in &headers {
            if k != header::SET_COOKIE {
                let _ = writeln!(h, "{k}: {}", v.to_str().unwrap_or(""));
            }
        }
        self.log.push(format!("{h}\n{body}"));
        Res {
            status,
            headers,
            body,
            bytes: bytes.to_vec(),
        }
    }

    pub async fn get(&mut self, uri: &str) -> Res {
        self.send(Method::GET, uri, None, &[]).await
    }

    pub async fn post(&mut self, uri: &str, body: &Value) -> Res {
        self.send(Method::POST, uri, Some(body), &[]).await
    }

    pub async fn put(&mut self, uri: &str, body: &Value) -> Res {
        self.send(Method::PUT, uri, Some(body), &[]).await
    }

    pub async fn delete(&mut self, uri: &str) -> Res {
        self.send(Method::DELETE, uri, None, &[]).await
    }

    /// Exchanges a setup code for a setup session and keeps its CSRF token.
    pub async fn start_setup(&mut self, code: &str) -> Res {
        let r = self
            .post("/api/v1/setup/session", &json!({ "setupCode": code }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        self.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
        r
    }

    /// Signs in and keeps the CSRF token. Returns the response.
    pub async fn login(&mut self, email: &str, password: &str) -> Res {
        let r = self
            .post(
                "/api/v1/auth/login",
                &json!({ "email": email, "password": password }),
            )
            .await;
        if r.status == StatusCode::OK {
            self.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
        }
        r
    }

    /// Signs in with Mailbox Login and keeps the CSRF token. Returns the response.
    pub async fn login_mailbox(&mut self, email: &str, password: &str) -> Res {
        let r = self
            .post(
                "/api/v1/auth/login",
                &json!({ "email": email, "password": password, "method": "mailbox_login" }),
            )
            .await;
        if r.status == StatusCode::OK {
            self.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
        }
        r
    }

    /// The person's mail accounts, once Mailbox Login has added at least one.
    ///
    /// The sign-in adds the mailbox in a task of its own and waits for it at
    /// most `MailOptions::auto_add_wait` (8 s); on a loaded machine it answers
    /// before the account exists, and a test that read the accounts at once
    /// went on with none (`mail_actions`: "no inbox folder: []"). So this waits
    /// for one, up to [`SYNC_DEADLINE`], and fails clearly otherwise.
    pub async fn mail_accounts(&mut self) -> Vec<Value> {
        let deadline = std::time::Instant::now() + SYNC_DEADLINE;
        loop {
            let r = self.get("/api/v1/mail/accounts").await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            if let Some(accounts) = r.json().as_array().filter(|a| !a.is_empty()) {
                return accounts.clone();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Mailbox Login added no mail account within {SYNC_DEADLINE:?}: {}",
                r.body
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// The id of the person's first mail account ([`Self::mail_accounts`]).
    pub async fn first_account(&mut self) -> String {
        let accounts = self.mail_accounts().await;
        accounts[0]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("an account without an id: {accounts:?}"))
            .to_owned()
    }

    /// Polls the sync state at `path` (a contacts or calendar sync) until it
    /// has finished, up to [`SYNC_DEADLINE`]; returns the last state. Fails
    /// with that state, never carries on with a sync that is still running.
    pub async fn sync_finished(&mut self, path: &str) -> Value {
        let deadline = std::time::Instant::now() + SYNC_DEADLINE;
        loop {
            let r = self.get(path).await;
            assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.body);
            let state = r.json();
            if state["state"] == "finished" {
                return state;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the sync at {path} did not finish within {SYNC_DEADLINE:?}: {state}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    pub fn session_cookie(&self) -> Option<String> {
        self.cookies.get("__Host-wemailit_session").cloned()
    }
}

impl Client<'_> {
    /// "Confirm It Is You" with a password; asserts it worked.
    pub async fn confirm_password(&mut self, password: &str) -> Res {
        let r = self
            .post("/api/v1/account/confirm", &json!({ "password": password }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r
    }
}

/// Decodes RFC 4648 base32 (upper case, no padding), as shown as the setup key.
pub fn base32_decode(s: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u64, 0u32);
    for ch in s.bytes().filter(|b| *b != b' ' && *b != b'=') {
        let v = ALPHABET
            .iter()
            .position(|a| *a == ch.to_ascii_uppercase())
            .expect("base32 character") as u64;
        buf = (buf << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    out
}

/// The TOTP code for a setup key at `now` (`offset` steps later or earlier).
pub fn totp(setup_key: &str, now: i64, offset: i64) -> String {
    let secret = base32_decode(setup_key);
    wemailit_server::two_step::code_at(&secret, wemailit_server::two_step::step_at(now) + offset)
}
