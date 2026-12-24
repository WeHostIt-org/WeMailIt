//! An in-process fake IMAP server for tests (compiled only for `cargo test`).
//!
//! It keeps mailboxes in memory and implements the subset of IMAP4rev1 the engine
//! uses: `CAPABILITY`, `STARTTLS`, `LOGIN`, `AUTHENTICATE PLAIN`, `ENABLE`, `LIST`,
//! `SELECT`/`EXAMINE` (with `CONDSTORE`), `UID SEARCH`, `UID FETCH` (with
//! `CHANGEDSINCE` and `VANISHED`), `APPEND` (with `APPENDUID`), `NOOP` and `LOGOUT`. CONDSTORE, QRESYNC,
//! SPECIAL-USE, `AUTH=PLAIN`, implicit TLS and STARTTLS are switchable so tests can
//! exercise every client path. Tests mutate the mailboxes between syncs.
//!
//! `IDLE` is offered only with [`FakeConfig::idle`]; during IDLE a test can
//! push untagged lines ([`FakeServer::push_idle`]) or drop the connection
//! ([`FakeServer::drop_idle`]), and wait for the server's state
//! ([`FakeServer::wait_for`]). A refused login is `login_reply`.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::session::Io;

/// A port on `127.0.0.1` where nothing listens until the test process ends. The
/// socket stays bound but never listens, so a connection is refused. (A port that is
/// bound and released can be given to another test's fake server, which answers.)
pub(crate) fn closed_port() -> u16 {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    std::mem::forget(socket);
    port
}

/// A test certificate and the matching server configuration.
pub(crate) struct TestCert {
    pub cert: CertificateDer<'static>,
    pub server_config: Arc<rustls::ServerConfig>,
}

impl TestCert {
    /// A self-signed certificate valid for the given names.
    pub fn new(names: &[&str]) -> Self {
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        let certified = rcgen::generate_simple_self_signed(names).unwrap();
        let cert = certified.cert.der().clone();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            certified.signing_key.serialize_der(),
        ));
        let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
        Self {
            cert,
            server_config: Arc::new(server_config),
        }
    }
}

/// How the fake secures connections.
#[derive(Clone, Default)]
pub(crate) enum FakeTls {
    /// Plain TCP, no STARTTLS offered.
    #[default]
    None,
    /// TLS from the first byte.
    Implicit(Arc<rustls::ServerConfig>),
    /// Plain TCP with STARTTLS.
    StartTls(Arc<rustls::ServerConfig>),
}

/// Feature switches.
#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct FakeConfig {
    pub condstore: bool,
    pub qresync: bool,
    pub special_use: bool,
    pub auth_plain: bool,
    pub tls: FakeTls,
    pub user: String,
    pub password: String,
    /// Announces and implements `MOVE` (RFC 6851).
    pub move_ext: bool,
    /// Announces `UIDPLUS` (`UID EXPUNGE`, `COPYUID`, `APPENDUID`).
    pub uidplus: bool,
    /// Announces and implements `REPLACE` (RFC 8508).
    pub replace: bool,
    /// Announces `CREATE-SPECIAL-USE` (RFC 6154): `CREATE ... (USE (\Drafts))`.
    pub create_special_use: bool,
    /// Announces and implements `IDLE` (RFC 2177): tests push untagged lines
    /// into it ([`FakeServer::push_idle`]) or drop it
    /// ([`FakeServer::drop_idle`]).
    pub idle: bool,
}

impl Default for FakeConfig {
    fn default() -> Self {
        Self {
            condstore: true,
            qresync: true,
            special_use: true,
            auth_plain: true,
            tls: FakeTls::None,
            user: "ada@example.org".into(),
            password: "correct \"horse\" battery\\staple".into(),
            move_ext: true,
            uidplus: true,
            replace: false,
            create_special_use: false,
            idle: false,
        }
    }
}

/// A message in a fake mailbox.
#[derive(Debug, Clone)]
pub(crate) struct FakeMessage {
    pub uid: u32,
    pub flags: Vec<String>,
    pub modseq: u64,
    pub raw: Vec<u8>,
    envelope: String,
    bodystructure: String,
}

/// What a test message looks like.
#[derive(Debug, Clone, Default)]
pub(crate) struct Spec {
    pub message_id: String,
    pub subject: String,
    pub from: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub body: String,
    pub attachment: bool,
    pub seen: bool,
    pub date: String,
}

impl Spec {
    pub fn new(message_id: &str, subject: &str) -> Self {
        Self {
            message_id: message_id.into(),
            subject: subject.into(),
            from: "bob@example.org".into(),
            body: format!("Body of {message_id}"),
            date: "Mon, 03 Jun 2024 10:00:00 +0000".into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn reply_to(mut self, parent: &str, references: &[&str]) -> Self {
        self.in_reply_to = Some(parent.into());
        self.references = references.iter().map(|r| (*r).to_owned()).collect();
        self
    }

    #[must_use]
    pub fn date(mut self, date: &str) -> Self {
        self.date = date.into();
        self
    }

    #[must_use]
    pub fn with_attachment(mut self) -> Self {
        self.attachment = true;
        self
    }

    #[must_use]
    pub fn seen(mut self) -> Self {
        self.seen = true;
        self
    }
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn addr(address: &str) -> String {
    let (local, domain) = address.split_once('@').unwrap_or((address, "invalid"));
    format!("((NIL NIL {} {}))", quote(local), quote(domain))
}

fn build(spec: &Spec) -> (Vec<u8>, String, String) {
    let mut headers = format!(
        "From: {}\r\nTo: ada@example.org\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: <{}>\r\n",
        spec.from, spec.subject, spec.date, spec.message_id
    );
    if let Some(parent) = &spec.in_reply_to {
        let _ = write!(headers, "In-Reply-To: <{parent}>\r\n");
    }
    if !spec.references.is_empty() {
        let refs: Vec<String> = spec.references.iter().map(|r| format!("<{r}>")).collect();
        let _ = write!(headers, "References: {}\r\n", refs.join("\r\n "));
    }
    headers.push_str("MIME-Version: 1.0\r\n");
    let text = format!("{}\r\n", spec.body);
    let text_lines = text.matches("\r\n").count();
    let text_part = format!(
        "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" {} {} NIL NIL NIL NIL)",
        text.len(),
        text_lines
    );
    let (raw, bodystructure) = if spec.attachment {
        let pdf = "JVBERi0xLjQK";
        let raw = format!(
            "{headers}Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n\
             --b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\
             --b1\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\n\
             Content-Disposition: attachment; filename=\"a.pdf\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{pdf}\r\n--b1--\r\n"
        );
        let bs = format!(
            "({text_part}(\"APPLICATION\" \"PDF\" (\"NAME\" \"a.pdf\") NIL NIL \"BASE64\" {} NIL \
             (\"ATTACHMENT\" (\"FILENAME\" \"a.pdf\")) NIL NIL) \"MIXED\" (\"BOUNDARY\" \"b1\") NIL NIL NIL)",
            pdf.len() + 2
        );
        (raw, bs)
    } else {
        (
            format!("{headers}Content-Type: text/plain; charset=utf-8\r\n\r\n{text}"),
            text_part,
        )
    };
    let envelope = format!(
        "({} {} {} {} {} {} NIL NIL {} {})",
        quote(&spec.date),
        quote(&spec.subject),
        addr(&spec.from),
        addr(&spec.from),
        addr(&spec.from),
        addr("ada@example.org"),
        spec.in_reply_to
            .as_ref()
            .map_or_else(|| "NIL".to_owned(), |p| quote(&format!("<{p}>"))),
        quote(&format!("<{}>", spec.message_id)),
    );
    (raw.into_bytes(), envelope, bodystructure)
}

/// A fake mailbox.
#[derive(Debug, Clone)]
pub(crate) struct FakeMailbox {
    pub name: String,
    pub special_use: Option<&'static str>,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub highestmodseq: u64,
    pub messages: Vec<FakeMessage>,
    /// Expunged UIDs with the mod-sequence of the expunge (for `VANISHED`).
    pub expunged: Vec<(u32, u64)>,
}

impl FakeMailbox {
    pub(crate) fn new(name: &str, special_use: Option<&'static str>) -> Self {
        Self {
            name: name.into(),
            special_use,
            uidvalidity: 1000,
            uidnext: 1,
            highestmodseq: 1,
            messages: Vec::new(),
            expunged: Vec::new(),
        }
    }
}

/// How `UID SEARCH` results are sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SearchStyle {
    /// `* SEARCH 1 2 3`.
    #[default]
    Plain,
    /// `* SEARCH 1 2 3 (MODSEQ 9)` (CONDSTORE servers).
    Modseq,
    /// `* ESEARCH UID ALL 1:3` (RFC 4731).
    Esearch,
    /// `* SEARCH` with no results, whatever the mailbox holds (a broken server).
    Empty,
}

/// Shared server state.
#[derive(Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // independent test switches
pub(crate) struct FakeState {
    pub mailboxes: Vec<FakeMailbox>,
    pub search_style: SearchStyle,
    /// `(verb, line)`: untagged `line` is sent before the tagged completion of the
    /// next command with that verb (e.g. `UID SEARCH`), once.
    pub inject: Vec<(String, String)>,
    /// Commands received, with `LOGIN`/`AUTHENTICATE` arguments removed.
    pub commands: Vec<String>,
    pub logins: u32,
    /// Makes `APPEND` fail with `NO`.
    pub fail_append: bool,
    /// Stalls the next command with this verb before answering it, once.
    pub hold: Option<Hold>,
    /// Passwords offered in `LOGIN` and `AUTHENTICATE PLAIN`, right or wrong
    /// (tests check which credentials reached which server).
    pub passwords: Vec<String>,
    /// Answers `UID FETCH` commands that ask for `ENVELOPE` without any message
    /// (a server that returns none of the requested UIDs).
    pub omit_fetch_envelopes: bool,
    /// Further `(user, password)` pairs accepted besides the configured one
    /// (changeable while the server runs).
    pub users: Vec<(String, String)>,
    /// TCP connections accepted.
    pub connections: u32,
    /// When set, `LOGIN` and `AUTHENTICATE` are answered with this status (for
    /// example `NO [UNAVAILABLE] Try again later`) whatever the credentials.
    pub login_reply: Option<String>,
    /// Mailboxes that `SELECT` opens read-only (`[READ-ONLY]`).
    pub read_only: Vec<String>,
    /// `(verb, status)`: the next command with that verb is answered with `status`
    /// (for example `NO [NOPERM] Permission denied`) without being carried out, once.
    pub fail: Vec<(String, String)>,
    /// What `SELECT` reports as `PERMANENTFLAGS`.
    pub permanent_flags: PermanentFlags,
    /// `UID STORE` is carried out but answered without the untagged `FETCH`
    /// (a server that does not report the new flags).
    pub silent_store: bool,
    /// `UID STORE +FLAGS` answers OK but does not keep keywords (only `\...`
    /// flags change): a server that drops a keyword it says it took.
    pub ignore_new_keywords: bool,
    /// `(verb, status)`: the next command with that verb **is** carried out, then
    /// answered with `status` (a server that refuses after doing part of it), once.
    pub fail_after: Vec<(String, String)>,
    /// The next command with this verb closes the connection without being
    /// carried out or answered, once.
    pub drop_before: Option<String>,
    /// The next command with this verb is carried out, then the connection is
    /// closed without an answer, once.
    pub drop_after: Option<String>,
    /// The next `COPYUID` code sent (by `UID COPY` or `UID MOVE`) is this text
    /// instead of the true one, e.g. `[COPYUID 1000 3 1] ` (with the trailing
    /// space), once.
    pub copyuid_override: Option<String>,
    /// `APPEND` and `UID REPLACE` answer without an `APPENDUID` code (a server
    /// without UIDPLUS, or one that leaves it out).
    pub omit_appenduid: bool,
    /// `CREATE` is refused with this status, once.
    pub fail_create: Option<String>,
    /// Added to every `RFC822.SIZE` reported (a server that stores messages
    /// with other line endings or rewritten headers than it was sent).
    pub size_offset: i64,
    /// `RFC822.SIZE` is left out of every `FETCH` answer.
    pub omit_size: bool,
    /// Untagged lines (without CRLF) sent once, to the first connection in
    /// `IDLE` that wakes ([`FakeServer::push_idle`]; tests run one watcher).
    pub idle_push: Vec<String>,
    /// Connections in `IDLE` close without an answer, once each, while set
    /// ([`FakeServer::drop_idle`]).
    pub idle_drop: bool,
    /// `IDLE` is ended by the server itself (tagged `OK`) right after its
    /// `+` and what was pushed, while set.
    pub idle_end_self: bool,
    /// Connections in `IDLE` now.
    pub idling: usize,
    /// `IDLE` commands answered with `+` so far.
    pub idles: usize,
    /// Wakes the connections in `IDLE` (a push or a drop).
    pub idle_wake: Arc<tokio::sync::Notify>,
    /// Announces `ESEARCH` (RFC 4731): `UID SEARCH RETURN (...)` is answered
    /// with `* ESEARCH`. Without it, `RETURN` is refused with `BAD`.
    pub esearch: bool,
    /// `UID SEARCH CHARSET UTF-8` is refused with `NO [BADCHARSET]` (a
    /// server that searches US-ASCII only).
    pub no_utf8_search: bool,
    /// `(mailbox, uid, date)`: the `INTERNALDATE` of that message (IMAP form,
    /// e.g. `05-Jun-2024 10:00:00 +0000`); every other message has
    /// `03-Jun-2024 10:00:05 +0000`. `SINCE` and `BEFORE` compare its day.
    pub internal_dates: Vec<(String, u32, String)>,
    /// `LITERAL+` is not announced: clients must wait for `+` before a
    /// literal.
    pub no_literal_plus: bool,
    /// The next synchronising literal (`{n}`) is refused with this tagged
    /// status (e.g. `NO [BADCHARSET (US-ASCII)] No`) instead of `+`, once;
    /// the command ends there.
    pub refuse_literal: Option<String>,
}

impl FakeState {
    /// The `INTERNALDATE` of `uid` in `mailbox` ([`FakeState::internal_dates`]).
    fn internal_date(&self, mailbox: &str, uid: u32) -> &str {
        self.internal_dates
            .iter()
            .find(|(m, u, _)| m == mailbox && *u == uid)
            .map_or("03-Jun-2024 10:00:05 +0000", |(_, _, d)| d.as_str())
    }
}

impl FakeState {
    /// Whether `user`/`password` may log in.
    fn accepts(&self, config: &FakeConfig, user: &[u8], password: &[u8]) -> bool {
        (user == config.user.as_bytes() && password == config.password.as_bytes())
            || self
                .users
                .iter()
                .any(|(u, p)| user == u.as_bytes() && password == p.as_bytes())
    }
}

/// What `SELECT` says in `PERMANENTFLAGS` (see [`FakeState::permanent_flags`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PermanentFlags {
    /// The system flags and `\*` (every flag and keyword is kept).
    #[default]
    All,
    /// Leaves out `\*` (keywords such as `$Junk` cannot be stored).
    NoKeywords,
    /// Leaves out `\Answered`.
    NoAnswered,
    /// Leaves out `\*` but lists the keywords the mailbox's messages have
    /// (a Dovecot folder that keeps no new keywords: those already used still
    /// work).
    KeywordsListed,
    /// No `PERMANENTFLAGS` at all (a minimal server).
    Missing,
}

/// A stalled command (see [`FakeState::hold`]).
#[derive(Debug, Clone)]
pub(crate) struct Hold {
    pub verb: String,
    /// Notified when the command arrived and is held.
    pub reached: Arc<tokio::sync::Notify>,
    /// Notify to let it be answered.
    pub release: Arc<tokio::sync::Notify>,
    /// Matching commands let through before the one that is held.
    pub skip: usize,
}

impl Hold {
    pub fn new(verb: &str) -> Self {
        Self {
            verb: verb.into(),
            reached: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
            skip: 0,
        }
    }

    /// Holds the `n + 1`th command with this verb instead of the next one.
    pub fn after(mut self, n: usize) -> Self {
        self.skip = n;
        self
    }
}

impl FakeState {
    fn mailbox_mut(&mut self, name: &str) -> &mut FakeMailbox {
        self.mailboxes
            .iter_mut()
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("no mailbox {name}"))
    }
}

/// A running fake server.
pub(crate) struct FakeServer {
    pub port: u16,
    pub state: Arc<Mutex<FakeState>>,
}

impl FakeServer {
    /// Starts a server with `INBOX`, `Sent` and `Trash` (and a `\Noselect` parent).
    pub async fn start(config: FakeConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(FakeState {
            mailboxes: vec![
                FakeMailbox::new("INBOX", None),
                FakeMailbox::new("Sent", Some("\\Sent")),
                FakeMailbox::new("Trash", Some("\\Trash")),
                FakeMailbox::new("Archive", None),
                FakeMailbox::new("Entw&APw-rfe", Some("\\Drafts")),
            ],
            ..FakeState::default()
        }));
        let shared = state.clone();
        let config = Arc::new(config);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                shared.lock().unwrap().connections += 1;
                let state = shared.clone();
                let config = config.clone();
                tokio::spawn(async move {
                    let _ = serve(stream, &config, &state).await;
                });
            }
        });
        Self { port, state }
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut FakeState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    /// Appends a message; returns its UID.
    pub fn add(&self, mailbox: &str, spec: &Spec) -> u32 {
        self.with(|s| {
            let mb = s.mailbox_mut(mailbox);
            let (raw, envelope, bodystructure) = build(spec);
            let uid = mb.uidnext;
            mb.uidnext += 1;
            mb.highestmodseq += 1;
            mb.messages.push(FakeMessage {
                uid,
                flags: if spec.seen {
                    vec!["\\Seen".into()]
                } else {
                    Vec::new()
                },
                modseq: mb.highestmodseq,
                raw,
                envelope,
                bodystructure,
            });
            uid
        })
    }

    /// Appends a complete raw message (described like an `APPEND`); returns its UID.
    pub fn add_raw(&self, mailbox: &str, raw: &[u8]) -> u32 {
        self.with(|s| {
            let mb = s.mailbox_mut(mailbox);
            let (envelope, bodystructure) = describe(raw);
            let uid = mb.uidnext;
            mb.uidnext += 1;
            mb.highestmodseq += 1;
            mb.messages.push(FakeMessage {
                uid,
                flags: Vec::new(),
                modseq: mb.highestmodseq,
                raw: raw.to_vec(),
                envelope,
                bodystructure,
            });
            uid
        })
    }

    pub fn set_flags(&self, mailbox: &str, uid: u32, flags: &[&str]) {
        self.with(|s| {
            let mb = s.mailbox_mut(mailbox);
            mb.highestmodseq += 1;
            let modseq = mb.highestmodseq;
            let m = mb.messages.iter_mut().find(|m| m.uid == uid).unwrap();
            m.flags = flags.iter().map(|f| (*f).to_owned()).collect();
            m.modseq = modseq;
        });
    }

    /// Replaces the `BODYSTRUCTURE` the server reports for a message.
    pub fn set_bodystructure(&self, mailbox: &str, uid: u32, bodystructure: String) {
        self.with(|s| {
            let mb = s.mailbox_mut(mailbox);
            let m = mb.messages.iter_mut().find(|m| m.uid == uid).unwrap();
            m.bodystructure = bodystructure;
        });
    }

    pub fn expunge(&self, mailbox: &str, uid: u32) {
        self.with(|s| {
            let mb = s.mailbox_mut(mailbox);
            mb.highestmodseq += 1;
            let modseq = mb.highestmodseq;
            mb.messages.retain(|m| m.uid != uid);
            mb.expunged.push((uid, modseq));
        });
    }

    /// Renumbers all messages from UID 1 with a new `UIDVALIDITY`.
    pub fn reset_uidvalidity(&self, mailbox: &str) {
        self.with(|s| {
            let mb = s.mailbox_mut(mailbox);
            mb.uidvalidity += 1;
            mb.expunged.clear();
            let mut uid = 1;
            for m in &mut mb.messages {
                m.uid = uid;
                uid += 1;
            }
            mb.uidnext = uid;
        });
    }

    pub fn remove_mailbox(&self, name: &str) {
        self.with(|s| s.mailboxes.retain(|m| m.name != name));
    }

    /// Adds an empty mailbox (raw, modified UTF-7 name).
    pub fn add_mailbox(&self, name: &str, special_use: Option<&'static str>) {
        self.with(|s| s.mailboxes.push(FakeMailbox::new(name, special_use)));
    }

    /// The flags of a message, or `None` if the mailbox has no such UID.
    pub fn flags(&self, mailbox: &str, uid: u32) -> Option<Vec<String>> {
        self.with(|s| {
            s.mailbox_mut(mailbox)
                .messages
                .iter()
                .find(|m| m.uid == uid)
                .map(|m| m.flags.clone())
        })
    }

    /// Sends the untagged `line` (without CRLF, e.g. `* 4 EXISTS`) to the
    /// connection in `IDLE` (now, or as soon as one is).
    pub fn push_idle(&self, line: &str) {
        let wake = self.with(|s| {
            s.idle_push.push(line.to_owned());
            s.idle_wake.clone()
        });
        wake.notify_waiters();
    }

    /// Closes the connections in `IDLE` without an answer (and the next ones
    /// that start IDLE while `drop` stays set).
    pub fn drop_idle(&self, drop: bool) {
        let wake = self.with(|s| {
            s.idle_drop = drop;
            s.idle_wake.clone()
        });
        wake.notify_waiters();
    }

    /// Waits (in real time, at most 20 s) until `check` holds for the state.
    pub async fn wait_for(&self, what: &str, check: impl Fn(&FakeState) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !self.with(|s| check(s)) {
            assert!(
                std::time::Instant::now() < deadline,
                "the fake IMAP server never saw: {what}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// The UIDs in a mailbox, ascending.
    pub fn uids(&self, mailbox: &str) -> Vec<u32> {
        self.with(|s| {
            s.mailbox_mut(mailbox)
                .messages
                .iter()
                .map(|m| m.uid)
                .collect()
        })
    }
}

/// Splits leading IMAP strings (atoms, quoted strings, literals) off a command.
fn take_string(input: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let input = input.strip_prefix(b" ").unwrap_or(input);
    if let Some(rest) = input.strip_prefix(b"\"") {
        let mut out = Vec::new();
        let mut i = 0;
        while i < rest.len() {
            match rest[i] {
                b'\\' if i + 1 < rest.len() => {
                    out.push(rest[i + 1]);
                    i += 2;
                }
                b'"' => return Some((out, &rest[i + 1..])),
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        None
    } else if input.starts_with(b"\x00LIT") {
        // Literal placeholder: "\0LIT<len>\0<bytes>".
        let rest = &input[4..];
        let end = rest.iter().position(|&b| b == 0)?;
        let len: usize = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
        let data = &rest[end + 1..];
        Some((data[..len].to_vec(), &data[len..]))
    } else {
        let end = input
            .iter()
            .position(|&b| b == b' ' || b == b'(' || b == b')')
            .unwrap_or(input.len());
        (end > 0).then(|| (input[..end].to_vec(), &input[end..]))
    }
}

fn parse_set(set: &str, max: u32) -> Vec<(u32, u32)> {
    set.split(',')
        .filter_map(|part| {
            let parse = |s: &str| if s == "*" { Some(max) } else { s.parse().ok() };
            match part.split_once(':') {
                Some((a, b)) => {
                    let (a, b) = (parse(a)?, parse(b)?);
                    Some((a.min(b), a.max(b)))
                }
                None => parse(part).map(|n| (n, n)),
            }
        })
        .collect()
}

fn in_set(ranges: &[(u32, u32)], uid: u32) -> bool {
    ranges.iter().any(|(a, b)| (*a..=*b).contains(&uid))
}

#[allow(clippy::struct_excessive_bools)]
struct Conn {
    authenticated: bool,
    selected: Option<String>,
    read_only: bool,
    qresync: bool,
    tls_active: bool,
}

enum End {
    Closed,
    StartTls,
}

async fn serve(
    stream: TcpStream,
    config: &FakeConfig,
    state: &Mutex<FakeState>,
) -> std::io::Result<()> {
    let mut conn = Conn {
        authenticated: false,
        selected: None,
        read_only: false,
        qresync: false,
        tls_active: false,
    };
    match &config.tls {
        FakeTls::Implicit(server) => {
            let tls = TlsAcceptor::from(server.clone()).accept(stream).await?;
            conn.tls_active = true;
            let mut io: BufReader<Box<dyn Io>> = BufReader::new(Box::new(tls));
            greet(&mut io).await?;
            session(&mut io, config, state, &mut conn).await?;
        }
        FakeTls::StartTls(server) => {
            let mut plain = BufReader::new(stream);
            greet(&mut plain).await?;
            if let End::StartTls = session(&mut plain, config, state, &mut conn).await? {
                let tls = TlsAcceptor::from(server.clone())
                    .accept(plain.into_inner())
                    .await?;
                conn.tls_active = true;
                let mut io: BufReader<Box<dyn Io>> = BufReader::new(Box::new(tls));
                session(&mut io, config, state, &mut conn).await?;
            }
        }
        FakeTls::None => {
            let mut plain = BufReader::new(stream);
            greet(&mut plain).await?;
            session(&mut plain, config, state, &mut conn).await?;
        }
    }
    Ok(())
}

async fn greet<S: Io>(io: &mut BufReader<S>) -> std::io::Result<()> {
    io.get_mut().write_all(b"* OK Fake IMAP ready\r\n").await?;
    io.get_mut().flush().await
}

fn capabilities(config: &FakeConfig, conn: &Conn) -> String {
    let mut caps = vec!["IMAP4rev1", "LITERAL+", "ENABLE"];
    if config.uidplus {
        caps.push("UIDPLUS");
    }
    if config.move_ext {
        caps.push("MOVE");
    }
    if matches!(config.tls, FakeTls::StartTls(_)) && !conn.tls_active {
        caps.push("STARTTLS");
    }
    if config.auth_plain {
        caps.push("AUTH=PLAIN");
    }
    if config.condstore {
        caps.push("CONDSTORE");
    }
    if config.qresync {
        caps.push("QRESYNC");
    }
    if config.special_use {
        caps.push("SPECIAL-USE");
    }
    if config.replace {
        caps.push("REPLACE");
    }
    if config.create_special_use {
        caps.push("CREATE-SPECIAL-USE");
    }
    if config.idle {
        caps.push("IDLE");
    }
    caps.join(" ")
}

/// Reads one command, inlining literals as `\0LIT<len>\0<bytes>` placeholders.
async fn read_command<S: Io>(io: &mut BufReader<S>) -> std::io::Result<Option<Vec<u8>>> {
    read_command_in(io, None).await
}

/// [`read_command`], refusing a synchronising literal when
/// [`FakeState::refuse_literal`] is set: the command is answered with that
/// status and an empty command is returned.
async fn read_command_in<S: Io>(
    io: &mut BufReader<S>,
    state: Option<&Mutex<FakeState>>,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    loop {
        let mut line = Vec::new();
        if io.read_until(b'\n', &mut line).await? == 0 {
            return Ok(None);
        }
        let line = line
            .strip_suffix(b"\r\n")
            .or_else(|| line.strip_suffix(b"\n"))
            .unwrap_or(&line)
            .to_vec();
        if let Some(open) = line.iter().rposition(|&b| b == b'{') {
            if line.ends_with(b"}") {
                let spec = std::str::from_utf8(&line[open + 1..line.len() - 1]).unwrap_or("");
                let (num, plus) = match spec.strip_suffix('+') {
                    Some(n) => (n, true),
                    None => (spec, false),
                };
                if let Ok(len) = num.parse::<usize>() {
                    out.extend_from_slice(&line[..open]);
                    let refusal = if plus {
                        None
                    } else {
                        state.and_then(|s| s.lock().unwrap().refuse_literal.take())
                    };
                    if let (Some(status), Some(state)) = (refusal, state) {
                        // Logged as sent (with its `{n}`), without the tag.
                        let sent = String::from_utf8_lossy(&line);
                        let logged = sent.split_once(' ').map_or("", |(_, rest)| rest);
                        state.lock().unwrap().commands.push(logged.to_owned());
                        let tag = out.split(|&b| b == b' ').next().unwrap_or_default();
                        let mut answer = tag.to_vec();
                        answer.extend_from_slice(format!(" {status}\r\n").as_bytes());
                        io.get_mut().write_all(&answer).await?;
                        io.get_mut().flush().await?;
                        return Ok(Some(Vec::new()));
                    }
                    if !plus {
                        io.get_mut().write_all(b"+ go ahead\r\n").await?;
                        io.get_mut().flush().await?;
                    }
                    let mut data = vec![0; len];
                    io.read_exact(&mut data).await?;
                    out.extend_from_slice(format!("\0LIT{len}\0").as_bytes());
                    out.extend_from_slice(&data);
                    continue;
                }
            }
        }
        out.extend_from_slice(&line);
        return Ok(Some(out));
    }
}

#[allow(clippy::too_many_lines)]
async fn session<S: Io>(
    io: &mut BufReader<S>,
    config: &FakeConfig,
    state: &Mutex<FakeState>,
    conn: &mut Conn,
) -> std::io::Result<End> {
    loop {
        let Some(line) = read_command_in(io, Some(state)).await? else {
            return Ok(End::Closed);
        };
        let Some(space) = line.iter().position(|&b| b == b' ') else {
            continue;
        };
        let tag = String::from_utf8_lossy(&line[..space]).to_string();
        let rest = &line[space + 1..];
        let (verb, args) = match take_string(rest) {
            Some((v, a)) => (String::from_utf8_lossy(&v).to_ascii_uppercase(), a),
            None => (String::new(), &b""[..]),
        };
        let (verb, args) = if verb == "UID" {
            match take_string(args) {
                Some((v, a)) => (
                    format!("UID {}", String::from_utf8_lossy(&v).to_ascii_uppercase()),
                    a,
                ),
                None => (verb, args),
            }
        } else {
            (verb, args)
        };
        let args_text = String::from_utf8_lossy(args).to_string();
        state
            .lock()
            .unwrap()
            .commands
            .push(if verb == "LOGIN" || verb == "AUTHENTICATE" {
                verb.clone()
            } else if verb == "APPEND" {
                // The message itself is not logged.
                let mailbox = take_string(args)
                    .map_or_default(|(m, _)| String::from_utf8_lossy(&m).to_string());
                format!("APPEND {mailbox}")
            } else if verb == "UID REPLACE" {
                let (uid, rest) = take_string(args).unwrap_or_default();
                let mailbox = take_string(rest)
                    .map_or_default(|(m, _)| String::from_utf8_lossy(&m).to_string());
                format!("UID REPLACE {} {mailbox}", String::from_utf8_lossy(&uid))
            } else {
                format!("{verb}{args_text}")
            });
        let hold = {
            let mut st = state.lock().unwrap();
            match st.hold.as_mut() {
                Some(h) if h.verb == verb && h.skip > 0 => {
                    h.skip -= 1;
                    None
                }
                Some(h) if h.verb == verb => st.hold.take(),
                _ => None,
            }
        };
        if let Some(hold) = hold {
            hold.reached.notify_one();
            hold.release.notified().await;
        }
        let take = |slot: &mut Option<String>| {
            if slot.as_deref() == Some(verb.as_str()) {
                slot.take()
            } else {
                None
            }
        };
        if take(&mut state.lock().unwrap().drop_before).is_some() {
            return Ok(End::Closed);
        }
        let failing = {
            let mut st = state.lock().unwrap();
            st.fail
                .iter()
                .position(|(v, _)| *v == verb)
                .map(|i| st.fail.remove(i).1)
        };

        let mut out = String::new();
        let mut binary: Vec<u8> = Vec::new();
        let mut status: String;
        match verb.as_str() {
            "CAPABILITY" => {
                let mut caps = capabilities(config, conn);
                let (esearch, no_literal_plus) = {
                    let st = state.lock().unwrap();
                    (st.esearch, st.no_literal_plus)
                };
                if esearch {
                    caps.push_str(" ESEARCH");
                }
                if no_literal_plus {
                    caps = caps.replace(" LITERAL+", "");
                }
                let _ = write!(out, "* CAPABILITY {caps}\r\n");
                status = "OK CAPABILITY done".into();
            }
            "NOOP" => status = "OK NOOP done".into(),
            "LOGOUT" => {
                io.get_mut()
                    .write_all(format!("* BYE bye\r\n{tag} OK LOGOUT done\r\n").as_bytes())
                    .await?;
                io.get_mut().flush().await?;
                return Ok(End::Closed);
            }
            "STARTTLS" => {
                if matches!(config.tls, FakeTls::StartTls(_)) && !conn.tls_active {
                    io.get_mut()
                        .write_all(format!("{tag} OK Begin TLS\r\n").as_bytes())
                        .await?;
                    io.get_mut().flush().await?;
                    return Ok(End::StartTls);
                }
                status = "BAD no STARTTLS".into();
            }
            "LOGIN" => {
                let ok =
                    take_string(args).and_then(|(u, rest)| take_string(rest).map(|(p, _)| (u, p)));
                if let Some((_, p)) = &ok {
                    let offered = String::from_utf8_lossy(p).to_string();
                    state.lock().unwrap().passwords.push(offered);
                }
                let forced = state.lock().unwrap().login_reply.clone();
                status = match ok {
                    _ if forced.is_some() => forced.unwrap_or_default(),
                    Some((u, p)) if state.lock().unwrap().accepts(config, &u, &p) => {
                        conn.authenticated = true;
                        state.lock().unwrap().logins += 1;
                        "OK LOGIN completed".into()
                    }
                    _ => "NO [AUTHENTICATIONFAILED] Authentication failed.".into(),
                };
            }
            "AUTHENTICATE" => {
                let (_, rest) = take_string(args).unwrap_or_default();
                let payload = if let Some((ir, _)) = take_string(rest) {
                    ir
                } else {
                    io.get_mut().write_all(b"+ \r\n").await?;
                    io.get_mut().flush().await?;
                    read_command(io).await?.unwrap_or_default()
                };
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(&payload)
                    .unwrap_or_default();
                if let Some(offered) = decoded.split(|&b| b == 0).nth(2) {
                    let offered = String::from_utf8_lossy(offered).to_string();
                    state.lock().unwrap().passwords.push(offered);
                }
                let mut parts = decoded.split(|&b| b == 0);
                let accepted = match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some(b""), Some(u), Some(p), None) => {
                        state.lock().unwrap().accepts(config, u, p)
                    }
                    _ => false,
                };
                let forced = state.lock().unwrap().login_reply.clone();
                status = if let Some(reply) = forced {
                    reply
                } else if config.auth_plain && accepted {
                    conn.authenticated = true;
                    state.lock().unwrap().logins += 1;
                    "OK AUTHENTICATE completed".into()
                } else {
                    "NO [AUTHENTICATIONFAILED] Authentication failed.".into()
                };
            }
            _ if !conn.authenticated => status = "BAD not authenticated".into(),
            "ENABLE" => {
                if config.qresync && args_text.to_ascii_uppercase().contains("QRESYNC") {
                    conn.qresync = true;
                    out.push_str("* ENABLED QRESYNC\r\n");
                }
                status = "OK ENABLE done".into();
            }
            "LIST" => {
                let st = state.lock().unwrap();
                out.push_str("* LIST (\\Noselect \\HasChildren) \"/\" \"Projects\"\r\n");
                for mb in &st.mailboxes {
                    let su = if config.special_use {
                        mb.special_use.map_or_default(|s| format!(" {s}"))
                    } else {
                        String::new()
                    };
                    let _ = write!(
                        out,
                        "* LIST (\\HasNoChildren{su}) \"/\" {}\r\n",
                        quote(&mb.name)
                    );
                }
                status = "OK LIST done".into();
            }
            "SELECT" | "EXAMINE" => {
                let name = take_string(args)
                    .map_or_default(|(n, _)| String::from_utf8_lossy(&n).to_string());
                let st = state.lock().unwrap();
                if let Some(mb) = st.mailboxes.iter().find(|m| m.name == name) {
                    let read_only = verb == "EXAMINE" || st.read_only.contains(&name);
                    conn.selected = Some(name);
                    conn.read_only = read_only;
                    let _ = write!(
                        out,
                        "* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n\
                         * {} EXISTS\r\n* 0 RECENT\r\n\
                         * OK [UIDVALIDITY {}] UIDs valid\r\n* OK [UIDNEXT {}] Predicted next UID\r\n",
                        mb.messages.len(),
                        mb.uidvalidity,
                        mb.uidnext,
                    );
                    if st.permanent_flags != PermanentFlags::Missing {
                        let mut used: Vec<String> = Vec::new();
                        if st.permanent_flags == PermanentFlags::KeywordsListed {
                            for f in mb.messages.iter().flat_map(|m| m.flags.iter()) {
                                if !f.starts_with('\\') && !used.contains(f) {
                                    used.push(f.clone());
                                }
                            }
                        }
                        let _ = write!(
                            out,
                            "* OK [PERMANENTFLAGS ({}\\Flagged \\Deleted \\Seen \\Draft{}{})] Limited\r\n",
                            if st.permanent_flags == PermanentFlags::NoAnswered {
                                ""
                            } else {
                                "\\Answered "
                            },
                            used.iter().fold(String::new(), |acc, f| acc + " " + f),
                            if matches!(
                                st.permanent_flags,
                                PermanentFlags::NoKeywords | PermanentFlags::KeywordsListed
                            ) {
                                ""
                            } else {
                                " \\*"
                            }
                        );
                    }
                    if config.condstore {
                        let _ =
                            write!(out, "* OK [HIGHESTMODSEQ {}] Highest\r\n", mb.highestmodseq);
                    }
                    status = format!(
                        "OK [{}] {verb} completed",
                        if read_only { "READ-ONLY" } else { "READ-WRITE" }
                    );
                } else {
                    conn.selected = None;
                    status = "NO [NONEXISTENT] Mailbox doesn't exist".into();
                }
            }
            _ if failing.is_some() => status = failing.unwrap_or_default(),
            "IDLE" if config.idle && conn.selected.is_some() => {
                let Some(done) = idle(io, state).await? else {
                    return Ok(End::Closed);
                };
                status = done;
            }
            "UID STORE" => {
                let mut st = state.lock().unwrap();
                (out, status) = uid_store(&mut st, config, conn, args);
                if st.silent_store {
                    out.clear();
                }
            }
            "UID COPY" | "UID MOVE" => {
                let mut st = state.lock().unwrap();
                (out, status) = uid_copy(&mut st, config, conn, args, verb == "UID MOVE");
            }
            "UID EXPUNGE" | "EXPUNGE" => {
                let mut st = state.lock().unwrap();
                (out, status) = expunge(&mut st, config, conn, args, verb == "UID EXPUNGE");
            }
            "UID SEARCH" => {
                let st = state.lock().unwrap();
                (out, status) = uid_search(&st, conn, &args_text, args);
            }
            "APPEND" => {
                let mut st = state.lock().unwrap();
                status = append(&mut st, args);
            }
            "UID REPLACE" if config.replace => {
                let mut st = state.lock().unwrap();
                (out, status) = uid_replace(&mut st, conn, args);
            }
            "CREATE" => {
                let mut st = state.lock().unwrap();
                status = create(&mut st, config, args);
            }
            "UID FETCH" => {
                let st = state.lock().unwrap();
                (binary, out, status) = uid_fetch(&st, config, conn, args);
            }
            _ => status = "BAD unknown command".into(),
        }
        {
            let mut st = state.lock().unwrap();
            if let Some(i) = st.fail_after.iter().position(|(v, _)| *v == verb) {
                status = st.fail_after.remove(i).1;
            }
            if take(&mut st.drop_after).is_some() {
                return Ok(End::Closed);
            }
        }
        let mut response = binary;
        response.extend_from_slice(out.as_bytes());
        let injected: Vec<String> = {
            let mut st = state.lock().unwrap();
            let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut st.inject)
                .into_iter()
                .partition(|(v, _)| *v == verb);
            st.inject = later;
            now.into_iter().map(|(_, l)| l).collect()
        };
        for line in injected {
            response.extend_from_slice(line.as_bytes());
            response.extend_from_slice(b"\r\n");
        }
        response.extend_from_slice(format!("{tag} {status}\r\n").as_bytes());
        io.get_mut().write_all(&response).await?;
        io.get_mut().flush().await?;
    }
}

/// `IDLE` after its `+`: sends what tests push until the client says `DONE`
/// (then the completion's status) or a drop is asked for (then `None`: the
/// connection closes without an answer).
async fn idle<S: Io>(
    io: &mut BufReader<S>,
    state: &Mutex<FakeState>,
) -> std::io::Result<Option<String>> {
    io.get_mut().write_all(b"+ idling\r\n").await?;
    io.get_mut().flush().await?;
    let wake = {
        let mut st = state.lock().unwrap();
        st.idling += 1;
        st.idles += 1;
        st.idle_wake.clone()
    };
    let result = idle_loop(io, state, &wake).await;
    state.lock().unwrap().idling -= 1;
    result
}

async fn idle_loop<S: Io>(
    io: &mut BufReader<S>,
    state: &Mutex<FakeState>,
    wake: &tokio::sync::Notify,
) -> std::io::Result<Option<String>> {
    loop {
        // Enabled before the state is read: a push after that is seen.
        let woken = wake.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();
        let (lines, drop, end_self) = {
            let mut st = state.lock().unwrap();
            (
                std::mem::take(&mut st.idle_push),
                st.idle_drop,
                st.idle_end_self,
            )
        };
        if drop {
            return Ok(None);
        }
        for line in lines {
            io.get_mut()
                .write_all(format!("{line}\r\n").as_bytes())
                .await?;
        }
        io.get_mut().flush().await?;
        if end_self {
            return Ok(Some("OK IDLE ended by the server".into()));
        }
        // `fill_buf` reads nothing away, so a push meanwhile loses no input.
        let closed = tokio::select! {
            buf = io.fill_buf() => buf?.is_empty(),
            () = &mut woken => continue,
        };
        if closed {
            return Ok(None);
        }
        let Some(line) = read_command(io).await? else {
            return Ok(None);
        };
        state
            .lock()
            .unwrap()
            .commands
            .push(String::from_utf8_lossy(&line).to_string());
        return Ok(Some(if line.eq_ignore_ascii_case(b"DONE") {
            "OK IDLE terminated".into()
        } else {
            "BAD expected DONE".into()
        }));
    }
}

/// `APPEND <mailbox> [(<flags>)] [<date>] <literal>`.
fn append(st: &mut FakeState, args: &[u8]) -> String {
    if st.fail_append {
        return "NO [SERVERBUG] Append failed".into();
    }
    let Some((name, rest)) = take_string(args) else {
        return "BAD missing mailbox".into();
    };
    let name = String::from_utf8_lossy(&name).to_string();
    let rest = rest.strip_prefix(b" ").unwrap_or(rest);
    let (flags, rest) = match rest.strip_prefix(b"(") {
        Some(inner) => {
            let end = inner.iter().position(|&b| b == b')').unwrap_or(inner.len());
            let flags: Vec<String> = String::from_utf8_lossy(&inner[..end])
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            (flags, &inner[(end + 1).min(inner.len())..])
        }
        None => (Vec::new(), rest),
    };
    let Some(start) = rest.windows(4).position(|w| w == b"\0LIT") else {
        return "BAD missing message literal".into();
    };
    let Some((raw, _)) = take_string(&rest[start..]) else {
        return "BAD bad literal".into();
    };
    let omit = st.omit_appenduid;
    let Some(mb) = st.mailboxes.iter_mut().find(|m| m.name == name) else {
        return "NO [TRYCREATE] Mailbox doesn't exist".into();
    };
    let uid = store_message(mb, flags, raw);
    if omit {
        "OK APPEND completed".into()
    } else {
        format!("OK [APPENDUID {} {uid}] APPEND completed", mb.uidvalidity)
    }
}

/// Adds a message to `mb`; returns its UID.
fn store_message(mb: &mut FakeMailbox, flags: Vec<String>, raw: Vec<u8>) -> u32 {
    let (envelope, bodystructure) = describe(&raw);
    let uid = mb.uidnext;
    mb.uidnext += 1;
    mb.highestmodseq += 1;
    mb.messages.push(FakeMessage {
        uid,
        flags,
        modseq: mb.highestmodseq,
        raw,
        envelope,
        bodystructure,
    });
    uid
}

/// `UID REPLACE <uid> <mailbox> (<flags>) <literal>` (RFC 8508): appends the
/// new message to `<mailbox>`, then removes `<uid>` from the selected mailbox
/// (and nothing else).
fn uid_replace(st: &mut FakeState, conn: &Conn, args: &[u8]) -> (String, String) {
    if let Err(status) = writable(st, conn) {
        return (String::new(), status);
    }
    let Some((uid, rest)) = take_string(args) else {
        return (String::new(), "BAD missing UID".into());
    };
    let Some(uid) = String::from_utf8_lossy(&uid).parse::<u32>().ok() else {
        return (String::new(), "BAD bad UID".into());
    };
    let rest = rest.strip_prefix(b" ").unwrap_or(rest);
    let Some((name, rest)) = take_string(rest) else {
        return (String::new(), "BAD missing mailbox".into());
    };
    let name = String::from_utf8_lossy(&name).to_string();
    let rest = rest.strip_prefix(b" ").unwrap_or(rest);
    let (flags, rest) = match rest.strip_prefix(b"(") {
        Some(inner) => {
            let end = inner.iter().position(|&b| b == b')').unwrap_or(inner.len());
            let flags: Vec<String> = String::from_utf8_lossy(&inner[..end])
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            (flags, &inner[(end + 1).min(inner.len())..])
        }
        None => (Vec::new(), rest),
    };
    let Some(start) = rest.windows(4).position(|w| w == b"\0LIT") else {
        return (String::new(), "BAD missing message literal".into());
    };
    let Some((raw, _)) = take_string(&rest[start..]) else {
        return (String::new(), "BAD bad literal".into());
    };
    let omit = st.omit_appenduid;
    let Some(target) = st.mailboxes.iter_mut().find(|m| m.name == name) else {
        return (String::new(), "NO [TRYCREATE] Mailbox doesn't exist".into());
    };
    let new_uid = store_message(target, flags, raw);
    let validity = target.uidvalidity;
    let mut out = String::new();
    if !omit {
        let _ = write!(
            out,
            "* OK [APPENDUID {validity} {new_uid}] Replacement message\r\n"
        );
    }
    let Ok(source) = writable(st, conn) else {
        return (out, "NO [NONEXISTENT] Mailbox is gone".into());
    };
    remove_messages(source, conn, &mut out, |m| m.uid == uid);
    (out, "OK REPLACE completed".into())
}

/// `CREATE <mailbox> [(USE (<flags>))]`.
fn create(st: &mut FakeState, config: &FakeConfig, args: &[u8]) -> String {
    if let Some(status) = st.fail_create.take() {
        return status;
    }
    let Some((name, rest)) = take_string(args) else {
        return "BAD missing mailbox".into();
    };
    let name = String::from_utf8_lossy(&name).to_string();
    if st.mailboxes.iter().any(|m| m.name == name) {
        return "NO [ALREADYEXISTS] Mailbox exists".into();
    }
    let rest = String::from_utf8_lossy(rest).to_ascii_uppercase();
    let special_use = if rest.contains("USE") {
        if !config.create_special_use {
            return "BAD USE not supported".into();
        }
        rest.contains("\\DRAFTS").then_some("\\Drafts")
    } else {
        None
    };
    st.mailboxes.push(FakeMailbox::new(&name, special_use));
    "OK CREATE completed".into()
}

/// A minimal `ENVELOPE` and `BODYSTRUCTURE` for an appended message.
fn describe(raw: &[u8]) -> (String, String) {
    use mail_parser::{AddressList, HeaderName, MessageParser};
    let Some(m) = MessageParser::new().parse(raw) else {
        return (
            "(NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL)".into(),
            "(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 0 0 NIL NIL NIL NIL)".into(),
        );
    };
    let raw_header = |h: HeaderName<'static>| {
        m.headers().get(h).map_or_else(
            || "NIL".to_owned(),
            |v| {
                let v = String::from_utf8_lossy(v.raw_value());
                quote(v.replace("\r\n", "").replace('\n', "").trim())
            },
        )
    };
    let addrs = |a: Option<AddressList<'_>>| {
        let list: Vec<String> = a.map_or_default(|a| {
            a.mailboxes()
                .filter_map(|x| x.address())
                .map(|address| {
                    let (local, domain) = address.split_once('@').unwrap_or((address, "x"));
                    format!("(NIL NIL {} {})", quote(local), quote(domain))
                })
                .collect()
        });
        if list.is_empty() {
            "NIL".to_owned()
        } else {
            format!("({})", list.join(""))
        }
    };
    let from = addrs(m.from());
    let envelope = format!(
        "({} {} {from} {from} {from} {} {} NIL {} {})",
        raw_header(HeaderName::Date),
        raw_header(HeaderName::Subject),
        addrs(m.to()),
        addrs(m.cc()),
        raw_header(HeaderName::InReplyTo),
        raw_header(HeaderName::MessageId),
    );
    let text = "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 10 1 NIL NIL NIL NIL)";
    // A calendar part is described as what it is (inline, as servers report an
    // invitation's `text/calendar` part); any other part as an attachment.
    let parts: Vec<&str> = m
        .attachments()
        .map(|a| {
            let calendar = a.content_type().is_some_and(|c| {
                c.ctype().eq_ignore_ascii_case("text")
                    && c.subtype()
                        .is_some_and(|s| s.eq_ignore_ascii_case("calendar"))
            });
            if calendar {
                "(\"TEXT\" \"CALENDAR\" (\"CHARSET\" \"UTF-8\" \"METHOD\" \"REQUEST\") NIL NIL \
                 \"7BIT\" 10 1 NIL NIL NIL NIL)"
            } else {
                "(\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 10 NIL \
                 (\"ATTACHMENT\" NIL) NIL NIL)"
            }
        })
        .collect();
    let bodystructure = if parts.is_empty() {
        text.to_owned()
    } else {
        format!(
            "({text}{} \"MIXED\" (\"BOUNDARY\" \"b\") NIL NIL NIL)",
            parts.concat()
        )
    };
    (envelope, bodystructure)
}

fn selected<'a>(st: &'a FakeState, conn: &Conn) -> Option<&'a FakeMailbox> {
    conn.selected
        .as_ref()
        .and_then(|n| st.mailboxes.iter().find(|m| &m.name == n))
}

/// One condition of a search on the server ([`search_keys`]).
enum Cond {
    Undeleted,
    Unseen,
    Flagged,
    Since((u32, u32, u32)),
    Before((u32, u32, u32)),
    /// A header field (`subject:`) holding the text.
    Header(&'static str, String),
    /// `OR` of two header conditions.
    Either((&'static str, String), (&'static str, String)),
    Body(String),
    Text(String),
}

/// `(year, month, day)` of an IMAP date (`3-Jun-2024`, also the start of an
/// `INTERNALDATE`).
fn imap_day(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.trim().split(' ').next()?.split('-');
    let day: u32 = parts.next()?.trim().parse().ok()?;
    let month = parts.next()?;
    let year: u32 = parts.next()?.parse().ok()?;
    let month = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|m| month.eq_ignore_ascii_case(m))?;
    Some((year, u32::try_from(month).ok()? + 1, day))
}

/// A search with the keys of a search on the server: an optional
/// `RETURN (...)`, an optional `CHARSET`, then `UNDELETED`, `UNSEEN`,
/// `FLAGGED`, `SINCE` / `BEFORE` and `SUBJECT` / `FROM` / `TO` / `BODY` /
/// `TEXT` with a string (quoted or a literal), matched without case.
/// Returns the matching UIDs and whether `RETURN` asked for `ESEARCH`, or
/// the status that refuses the command.
// A test server's parser: one key after another, read in one place.
#[allow(clippy::too_many_lines)]
fn search_keys(st: &FakeState, mb: &FakeMailbox, args: &[u8]) -> Result<(Vec<u32>, bool), String> {
    let mut rest = args.strip_prefix(b" ").unwrap_or(args);
    let mut esearch = false;
    if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"RETURN (") {
        if !st.esearch {
            return Err("BAD RETURN without ESEARCH".into());
        }
        let close = rest
            .iter()
            .position(|&b| b == b')')
            .ok_or("BAD unterminated RETURN")?;
        rest = &rest[close + 1..];
        esearch = true;
    }
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).to_lowercase();
    let mut conds = Vec::new();
    while let Some((token, after)) = take_string(rest) {
        rest = after;
        let key = String::from_utf8_lossy(&token).to_ascii_uppercase();
        let mut operand = || {
            let (value, after) = take_string(rest).ok_or("BAD missing operand")?;
            rest = after;
            Ok::<_, String>(value)
        };
        conds.push(match key.as_str() {
            "CHARSET" => {
                let charset = String::from_utf8_lossy(&operand()?).to_ascii_uppercase();
                if charset == "US-ASCII" || (charset == "UTF-8" && !st.no_utf8_search) {
                    continue;
                }
                return Err("NO [BADCHARSET (US-ASCII)] Unsupported charset".into());
            }
            "UNDELETED" => Cond::Undeleted,
            "UNSEEN" => Cond::Unseen,
            "FLAGGED" => Cond::Flagged,
            "SINCE" | "BEFORE" => {
                let day = imap_day(&String::from_utf8_lossy(&operand()?)).ok_or("BAD date")?;
                if key == "SINCE" {
                    Cond::Since(day)
                } else {
                    Cond::Before(day)
                }
            }
            "SUBJECT" => Cond::Header("subject:", text(operand()?)),
            "FROM" => Cond::Header("from:", text(operand()?)),
            "TO" => Cond::Header("to:", text(operand()?)),
            "CC" => Cond::Header("cc:", text(operand()?)),
            // Only `OR <header key> <string> <header key> <string>` (what a
            // Sent To condition sends).
            "OR" => {
                let mut header = || {
                    let key = String::from_utf8_lossy(&operand()?).to_ascii_uppercase();
                    let field = match key.as_str() {
                        "SUBJECT" => "subject:",
                        "FROM" => "from:",
                        "TO" => "to:",
                        "CC" => "cc:",
                        _ => return Err(format!("BAD unknown OR key {key}")),
                    };
                    Ok::<_, String>((field, text(operand()?)))
                };
                let first = header()?;
                let second = header()?;
                Cond::Either(first, second)
            }
            "BODY" => Cond::Body(text(operand()?)),
            "TEXT" => Cond::Text(text(operand()?)),
            _ => return Err(format!("BAD unknown search key {key}")),
        });
    }
    if !rest.iter().all(|&b| b == b' ') {
        return Err("BAD trailing search text".into());
    }
    let matches = |m: &FakeMessage| {
        let split = m
            .raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map_or(m.raw.len(), |p| p + 4);
        let header = String::from_utf8_lossy(&m.raw[..split]).to_lowercase();
        let body = String::from_utf8_lossy(&m.raw[split..]).to_lowercase();
        let has = |flag: &str| m.flags.iter().any(|f| f.eq_ignore_ascii_case(flag));
        let day = imap_day(st.internal_date(&mb.name, m.uid));
        let in_header = |field: &str, needle: &str| {
            header
                .split("\r\n")
                .any(|l| l.starts_with(field) && l[field.len()..].contains(needle))
        };
        conds.iter().all(|c| match c {
            Cond::Either((f1, n1), (f2, n2)) => in_header(f1, n1) || in_header(f2, n2),
            Cond::Undeleted => !has("\\Deleted"),
            Cond::Unseen => !has("\\Seen"),
            Cond::Flagged => has("\\Flagged"),
            Cond::Since(d) => day.is_some_and(|day| day >= *d),
            Cond::Before(d) => day.is_some_and(|day| day < *d),
            Cond::Header(field, needle) => header
                .split("\r\n")
                .any(|l| l.starts_with(*field) && l[field.len()..].contains(needle.as_str())),
            Cond::Body(needle) => body.contains(needle.as_str()),
            Cond::Text(needle) => {
                header.contains(needle.as_str()) || body.contains(needle.as_str())
            }
        })
    };
    Ok((
        mb.messages
            .iter()
            .filter(|m| matches(m))
            .map(|m| m.uid)
            .collect(),
        esearch,
    ))
}

fn uid_search(st: &FakeState, conn: &Conn, args: &str, raw_args: &[u8]) -> (String, String) {
    let Some(mb) = selected(st, conn) else {
        return (String::new(), "BAD no mailbox selected".into());
    };
    let max = mb.messages.iter().map(|m| m.uid).max().unwrap_or(0);
    let criteria = args.trim().to_ascii_uppercase();
    if !(criteria == "ALL" || criteria.starts_with("UID ") || criteria.starts_with("HEADER ")) {
        let (uids, esearch) = match search_keys(st, mb, raw_args) {
            Ok(found) => found,
            Err(status) => return (String::new(), status),
        };
        let mut out = String::new();
        if esearch {
            out.push_str("* ESEARCH UID");
            if !uids.is_empty() {
                let _ = write!(out, " ALL {}", super::session::uid_set(&uids));
            }
        } else {
            out.push_str("* SEARCH");
            for uid in &uids {
                let _ = write!(out, " {uid}");
            }
        }
        out.push_str("\r\n");
        return (out, "OK SEARCH done".into());
    }
    // `HEADER <field> "<text>"`: a case-insensitive substring of the field's
    // value, as RFC 3501 says.
    let header = criteria.strip_prefix("HEADER ").and_then(|rest| {
        let (field, text) = rest.split_once(' ')?;
        let text = text.trim().trim_matches('"').to_ascii_lowercase();
        Some((format!("{}:", field.to_ascii_lowercase()), text))
    });
    let ranges = if criteria == "ALL" || header.is_some() {
        vec![(1, u32::MAX)]
    } else if let Some(set) = criteria.strip_prefix("UID ") {
        parse_set(set, max)
    } else {
        Vec::new()
    };
    let has_header = |m: &FakeMessage| {
        let Some((field, text)) = &header else {
            return true;
        };
        let split = m
            .raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map_or(m.raw.len(), |p| p + 4);
        String::from_utf8_lossy(&m.raw[..split])
            .to_ascii_lowercase()
            .split("\r\n")
            .any(|l| l.starts_with(field.as_str()) && l[field.len()..].contains(text.as_str()))
    };
    let uids: Vec<u32> = mb
        .messages
        .iter()
        .filter(|m| in_set(&ranges, m.uid) && has_header(m))
        .map(|m| m.uid)
        .collect();
    let mut out = String::new();
    match st.search_style {
        SearchStyle::Esearch => {
            out.push_str("* ESEARCH UID");
            if !uids.is_empty() {
                let _ = write!(out, " ALL {}", super::session::uid_set(&uids));
            }
        }
        SearchStyle::Empty => out.push_str("* SEARCH"),
        SearchStyle::Plain | SearchStyle::Modseq => {
            out.push_str("* SEARCH");
            for uid in &uids {
                let _ = write!(out, " {uid}");
            }
            if st.search_style == SearchStyle::Modseq && !uids.is_empty() {
                let _ = write!(out, " (MODSEQ {})", mb.highestmodseq);
            }
        }
    }
    out.push_str("\r\n");
    (out, "OK SEARCH done".into())
}

fn header_fields(header: &[u8], names: &[String]) -> Vec<u8> {
    let wanted: Vec<String> = names
        .iter()
        .map(|n| format!("{}:", n.to_ascii_lowercase()))
        .collect();
    let header = String::from_utf8_lossy(header).to_string();
    let mut picked = String::new();
    let mut keep = false;
    for l in header.split("\r\n") {
        if !(l.starts_with(' ') || l.starts_with('\t')) {
            keep = wanted.iter().any(|w| l.to_ascii_lowercase().starts_with(w));
        }
        if keep {
            picked.push_str(l);
            picked.push_str("\r\n");
        }
    }
    picked.push_str("\r\n");
    picked.into_bytes()
}

#[allow(clippy::too_many_lines)] // one branch per fetch item
fn uid_fetch(
    st: &FakeState,
    config: &FakeConfig,
    conn: &Conn,
    args: &[u8],
) -> (Vec<u8>, String, String) {
    let Some(mb) = selected(st, conn) else {
        return (Vec::new(), String::new(), "BAD no mailbox selected".into());
    };
    let (set, rest) = take_string(args).unwrap_or_default();
    let set = String::from_utf8_lossy(&set).to_string();
    let rest = String::from_utf8_lossy(rest).to_ascii_uppercase();
    let max = mb.messages.iter().map(|m| m.uid).max().unwrap_or(0);
    let ranges = parse_set(&set, max);
    let changed_since: Option<u64> = rest.find("CHANGEDSINCE ").and_then(|i| {
        rest[i + 13..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|n| n.parse().ok())
    });
    let vanished = rest.contains("VANISHED");
    if st.omit_fetch_envelopes && rest.contains("ENVELOPE") {
        return (Vec::new(), String::new(), "OK FETCH done".into());
    }
    if changed_since.is_some() && !config.condstore {
        return (
            Vec::new(),
            String::new(),
            "BAD CHANGEDSINCE not supported".into(),
        );
    }
    let mut out: Vec<u8> = Vec::new();
    if vanished {
        if !conn.qresync {
            return (Vec::new(), String::new(), "BAD QRESYNC not enabled".into());
        }
        let since = changed_since.unwrap_or(0);
        let gone: Vec<String> = mb
            .expunged
            .iter()
            .filter(|(uid, ms)| *ms > since && in_set(&ranges, *uid))
            .map(|(uid, _)| uid.to_string())
            .collect();
        if !gone.is_empty() {
            out.extend_from_slice(
                format!("* VANISHED (EARLIER) {}\r\n", gone.join(",")).as_bytes(),
            );
        }
    }
    for (seq, m) in mb.messages.iter().enumerate() {
        if !in_set(&ranges, m.uid) || changed_since.is_some_and(|since| m.modseq <= since) {
            continue;
        }
        let mut attrs = vec![format!("UID {}", m.uid)];
        if rest.contains("FLAGS") || changed_since.is_some() {
            attrs.push(format!("FLAGS ({})", m.flags.join(" ")));
        }
        if config.condstore && (rest.contains("MODSEQ") || changed_since.is_some()) {
            attrs.push(format!("MODSEQ ({})", m.modseq));
        }
        if rest.contains("INTERNALDATE") {
            attrs.push(format!(
                "INTERNALDATE \"{}\"",
                st.internal_date(&mb.name, m.uid)
            ));
        }
        if rest.contains("RFC822.SIZE") && !st.omit_size {
            let size = i64::try_from(m.raw.len()).unwrap_or(i64::MAX) + st.size_offset;
            attrs.push(format!("RFC822.SIZE {}", size.max(0)));
        }
        if rest.contains("ENVELOPE") {
            attrs.push(format!("ENVELOPE {}", m.envelope));
        }
        if rest.contains("BODYSTRUCTURE") {
            attrs.push(format!("BODYSTRUCTURE {}", m.bodystructure));
        }
        out.extend_from_slice(format!("* {} FETCH ({}", seq + 1, attrs.join(" ")).as_bytes());
        let split = m
            .raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map_or(m.raw.len(), |p| p + 4);
        let mut sections: Vec<(String, Vec<u8>)> = Vec::new();
        if let Some(i) = rest.find("BODY.PEEK[HEADER.FIELDS (") {
            let list = &rest[i + 25..];
            let names: Vec<String> = list[..list.find(')').unwrap_or(list.len())]
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            sections.push((
                format!("BODY[HEADER.FIELDS ({})]", names.join(" ")),
                header_fields(&m.raw[..split], &names),
            ));
        }
        if let Some(i) = rest.find("BODY.PEEK[TEXT]<0.") {
            let n: usize = rest[i + 18..]
                .split('>')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let text = &m.raw[split..];
            sections.push(("BODY[TEXT]<0>".into(), text[..n.min(text.len())].to_vec()));
        }
        if rest.contains("BODY.PEEK[]") {
            sections.push(("BODY[]".into(), m.raw.clone()));
        }
        for (name, data) in sections {
            out.extend_from_slice(format!(" {name} {{{}}}\r\n", data.len()).as_bytes());
            out.extend_from_slice(&data);
        }
        out.extend_from_slice(b")\r\n");
    }
    (out, String::new(), "OK FETCH done".into())
}

/// The selected mailbox, mutably, or the `BAD`/`NO` status that refuses a change.
fn writable<'a>(st: &'a mut FakeState, conn: &Conn) -> Result<&'a mut FakeMailbox, String> {
    let Some(name) = conn.selected.clone() else {
        return Err("BAD no mailbox selected".into());
    };
    if conn.read_only {
        return Err("NO [READ-ONLY] Mailbox is read-only".into());
    }
    st.mailboxes
        .iter_mut()
        .find(|m| m.name == name)
        .ok_or_else(|| "NO [NONEXISTENT] Mailbox is gone".into())
}

/// Removes the messages `remove` picks, answering `EXPUNGE` (or `VANISHED` with
/// QRESYNC) for each, and records them for later `VANISHED (EARLIER)`.
fn remove_messages(
    mb: &mut FakeMailbox,
    conn: &Conn,
    out: &mut String,
    remove: impl Fn(&FakeMessage) -> bool,
) -> Vec<u32> {
    let mut gone = Vec::new();
    while let Some(index) = mb.messages.iter().position(&remove) {
        let m = mb.messages.remove(index);
        mb.highestmodseq += 1;
        mb.expunged.push((m.uid, mb.highestmodseq));
        if !conn.qresync {
            let _ = write!(out, "* {} EXPUNGE\r\n", index + 1);
        }
        gone.push(m.uid);
    }
    if conn.qresync && !gone.is_empty() {
        let _ = write!(out, "* VANISHED {}\r\n", super::session::uid_set(&gone));
    }
    gone
}

/// `UID STORE <set> (+|-)FLAGS[.SILENT] (<flags>)`.
fn uid_store(
    st: &mut FakeState,
    config: &FakeConfig,
    conn: &Conn,
    args: &[u8],
) -> (String, String) {
    let ignore_keywords = st.ignore_new_keywords;
    let mb = match writable(st, conn) {
        Ok(mb) => mb,
        Err(status) => return (String::new(), status),
    };
    let (set, rest) = take_string(args).unwrap_or_default();
    let set = String::from_utf8_lossy(&set).to_string();
    let rest = String::from_utf8_lossy(rest).trim().to_owned();
    let Some((item, flags)) = rest.split_once(' ') else {
        return (String::new(), "BAD missing flags".into());
    };
    let item = item.to_ascii_uppercase();
    let (add, silent) = match item.as_str() {
        "+FLAGS" => (true, false),
        "+FLAGS.SILENT" => (true, true),
        "-FLAGS" => (false, false),
        "-FLAGS.SILENT" => (false, true),
        _ => return (String::new(), "BAD unsupported STORE item".into()),
    };
    let Some(flags) = flags
        .trim()
        .strip_prefix('(')
        .and_then(|f| f.strip_suffix(')'))
    else {
        return (String::new(), "BAD flags must be a list".into());
    };
    let flags: Vec<String> = flags.split_whitespace().map(str::to_owned).collect();
    let max = mb.messages.iter().map(|m| m.uid).max().unwrap_or(0);
    let ranges = parse_set(&set, max);
    let mut out = String::new();
    let mut modseq = mb.highestmodseq;
    for (seq, m) in mb.messages.iter_mut().enumerate() {
        if !in_set(&ranges, m.uid) {
            continue;
        }
        let before = m.flags.clone();
        for flag in &flags {
            let has = m.flags.iter().any(|f| f.eq_ignore_ascii_case(flag));
            if add && !has && ignore_keywords && !flag.starts_with('\\') {
                // Said OK, but the keyword is not kept.
            } else if add && !has {
                m.flags.push(flag.clone());
            } else if !add && has {
                m.flags.retain(|f| !f.eq_ignore_ascii_case(flag));
            }
        }
        if m.flags != before {
            modseq += 1;
            m.modseq = modseq;
        }
        if !silent {
            let mut attrs = format!("UID {} FLAGS ({})", m.uid, m.flags.join(" "));
            if config.condstore {
                let _ = write!(attrs, " MODSEQ ({})", m.modseq);
            }
            let _ = write!(out, "* {} FETCH ({attrs})\r\n", seq + 1);
        }
    }
    mb.highestmodseq = modseq;
    (out, "OK STORE completed".into())
}

/// `UID COPY <set> <mailbox>` and `UID MOVE <set> <mailbox>`.
fn uid_copy(
    st: &mut FakeState,
    config: &FakeConfig,
    conn: &Conn,
    args: &[u8],
    moving: bool,
) -> (String, String) {
    if moving && !config.move_ext {
        return (String::new(), "BAD unknown command".into());
    }
    let (set, rest) = take_string(args).unwrap_or_default();
    let set = String::from_utf8_lossy(&set).to_string();
    let Some((target, _)) = take_string(rest) else {
        return (String::new(), "BAD missing mailbox".into());
    };
    let target = String::from_utf8_lossy(&target).to_string();
    let Some(source_name) = conn.selected.clone() else {
        return (String::new(), "BAD no mailbox selected".into());
    };
    if moving && conn.read_only {
        return (String::new(), "NO [READ-ONLY] Mailbox is read-only".into());
    }
    if !st.mailboxes.iter().any(|m| m.name == target) {
        return (String::new(), "NO [TRYCREATE] Mailbox doesn't exist".into());
    }
    let copies: Vec<FakeMessage> = {
        let source = st.mailbox_mut(&source_name);
        let max = source.messages.iter().map(|m| m.uid).max().unwrap_or(0);
        let ranges = parse_set(&set, max);
        source
            .messages
            .iter()
            .filter(|m| in_set(&ranges, m.uid))
            .cloned()
            .collect()
    };
    if copies.is_empty() {
        return (String::new(), "OK No messages copied".into());
    }
    let target_mb = st.mailbox_mut(&target);
    let mut pairs = Vec::new();
    for mut m in copies {
        let old = m.uid;
        m.uid = target_mb.uidnext;
        target_mb.uidnext += 1;
        target_mb.highestmodseq += 1;
        m.modseq = target_mb.highestmodseq;
        pairs.push((old, m.uid));
        target_mb.messages.push(m);
    }
    let forged = st.copyuid_override.take();
    let target_mb = st.mailbox_mut(&target);
    let code = if let Some(forged) = forged {
        forged
    } else if config.uidplus {
        let (old, new): (Vec<u32>, Vec<u32>) = pairs.iter().copied().unzip();
        format!(
            "[COPYUID {} {} {}] ",
            target_mb.uidvalidity,
            super::session::uid_set(&old),
            super::session::uid_set(&new)
        )
    } else {
        String::new()
    };
    if !moving {
        return (String::new(), format!("OK {code}COPY completed"));
    }
    let mut out = String::new();
    if !code.is_empty() {
        let _ = write!(out, "* OK {code}Moved UIDs.\r\n");
    }
    let moved: Vec<u32> = pairs.iter().map(|(old, _)| *old).collect();
    let source = st.mailbox_mut(&source_name);
    remove_messages(source, conn, &mut out, |m| moved.contains(&m.uid));
    (out, "OK Move completed".into())
}

/// `UID EXPUNGE <set>` (UIDPLUS) and plain `EXPUNGE`.
fn expunge(
    st: &mut FakeState,
    config: &FakeConfig,
    conn: &Conn,
    args: &[u8],
    by_uid: bool,
) -> (String, String) {
    if by_uid && !config.uidplus {
        return (String::new(), "BAD unknown command".into());
    }
    let mb = match writable(st, conn) {
        Ok(mb) => mb,
        Err(status) => return (String::new(), status),
    };
    let max = mb.messages.iter().map(|m| m.uid).max().unwrap_or(0);
    let ranges = if by_uid {
        let (set, _) = take_string(args).unwrap_or_default();
        parse_set(&String::from_utf8_lossy(&set), max)
    } else {
        vec![(1, u32::MAX)]
    };
    let mut out = String::new();
    remove_messages(mb, conn, &mut out, |m| {
        in_set(&ranges, m.uid) && m.flags.iter().any(|f| f.eq_ignore_ascii_case("\\Deleted"))
    });
    (out, "OK Expunge completed".into())
}
