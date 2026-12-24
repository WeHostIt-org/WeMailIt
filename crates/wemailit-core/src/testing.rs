//! Test support for other crates (the `test-support` feature only).
//!
//! The engine's own tests use in-process fake IMAP and SMTP servers. This module
//! makes them reachable from the server crate's integration tests, so they can
//! exercise Mailbox Login, the mail routes and sending against real IMAP and SMTP
//! conversations over TLS without any production switch that weakens TLS or the
//! connect policy ([`FakeSmtp`] works like [`FakeImap`]; trust both certificates
//! with one [`TestHooks::trust_roots`] call):
//!
//! - [`FakeImap::start`] runs the fake on `127.0.0.1` with implicit TLS and a
//!   fresh self-signed certificate for `127.0.0.1`;
//! - [`FakeImap::test_hooks`] returns [`TestHooks`] that make an engine trust
//!   exactly that certificate (certificate and host name are still verified);
//! - the host must still allow-list `127.0.0.1` and the port in its
//!   [`ConnectPolicy`](crate::ConnectPolicy), as for any private mail server.
//!
//! The feature is enabled only from `[dev-dependencies]` and refuses to compile in
//! an optimised build (see the crate root), so it never reaches a release binary.

use crate::engine::TestHooks;
use crate::error::Result;
use crate::imap::fake::{FakeConfig, FakeServer, FakeTls, Spec, TestCert};

/// A port on `127.0.0.1` where nothing listens until the test process ends: it stays
/// taken, so no other test's server can get it, and connections are refused.
///
/// # Panics
///
/// If no port can be bound.
#[must_use]
pub fn closed_port() -> u16 {
    crate::imap::fake::closed_port()
}

/// A running fake IMAP server (implicit TLS on `127.0.0.1`). It stops when the
/// test's Tokio runtime ends.
pub struct FakeImap {
    server: FakeServer,
    cert: Vec<u8>,
}

impl std::fmt::Debug for FakeImap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeImap")
            .field("port", &self.server.port)
            .finish_non_exhaustive()
    }
}

impl FakeImap {
    /// Starts a server with the folders `INBOX`, `Sent`, `Trash`, `Archive` and a
    /// drafts folder, and no users (add them with [`FakeImap::add_user`]). Every
    /// user sees the same folders.
    ///
    /// # Panics
    ///
    /// If the listener cannot be bound or the certificate cannot be made.
    pub async fn start() -> Self {
        Self::start_for(&["127.0.0.1", "localhost"]).await
    }

    /// [`FakeImap::start`] with a certificate for `names` (host names or IP
    /// addresses): a test that connects to it by a name of its own (see
    /// `TestHooks::with_mail_names`).
    ///
    /// # Panics
    ///
    /// As [`FakeImap::start`].
    pub async fn start_for(names: &[&str]) -> Self {
        let cert = TestCert::new(names);
        let config = FakeConfig {
            tls: FakeTls::Implicit(cert.server_config.clone()),
            // The configured pair is unusable; users come from `add_user`.
            user: "\u{0}unused".into(),
            password: "\u{0}unused".into(),
            ..FakeConfig::default()
        };
        let server = FakeServer::start(config).await;
        Self {
            server,
            cert: cert.cert.to_vec(),
        }
    }

    /// The TCP port it listens on (on `127.0.0.1`).
    pub fn port(&self) -> u16 {
        self.server.port
    }

    /// The server certificate (DER).
    pub fn certificate_der(&self) -> &[u8] {
        &self.cert
    }

    /// Hooks that make an engine trust this server's certificate.
    ///
    /// # Errors
    ///
    /// If the certificate cannot be used as a root.
    pub fn test_hooks(&self) -> Result<TestHooks> {
        TestHooks::trust_roots(std::slice::from_ref(&self.cert))
    }

    /// Accepts `user` with `password` from now on (replacing an earlier password).
    pub fn add_user(&self, user: &str, password: &str) {
        self.server.with(|s| {
            s.users.retain(|(u, _)| u != user);
            s.users.push((user.to_owned(), password.to_owned()));
        });
    }

    /// Accepts `user` with `password` too, beside the passwords that work now (an
    /// app password).
    pub fn add_password(&self, user: &str, password: &str) {
        self.server
            .with(|s| s.users.push((user.to_owned(), password.to_owned())));
    }

    /// Stops accepting `user` with `password`; other passwords go on working.
    pub fn remove_password(&self, user: &str, password: &str) {
        self.server
            .with(|s| s.users.retain(|(u, p)| u != user || p != password));
    }

    /// Stops accepting `user`.
    pub fn remove_user(&self, user: &str) {
        self.server.with(|s| s.users.retain(|(u, _)| u != user));
    }

    /// Adds a message with this `Message-ID`, subject and plain-text body to
    /// `mailbox` (for example `INBOX`). Returns its UID.
    ///
    /// # Panics
    ///
    /// If the mailbox does not exist.
    pub fn add_message(&self, mailbox: &str, message_id: &str, subject: &str, body: &str) -> u32 {
        let mut spec = Spec::new(message_id, subject);
        body.clone_into(&mut spec.body);
        self.server.add(mailbox, &spec)
    }

    /// [`FakeImap::add_message`] with one attachment after the text: `a.pdf`
    /// (`application/pdf`, base64, the 9 bytes `%PDF-1.4\n`). Returns its UID.
    ///
    /// # Panics
    ///
    /// If the mailbox does not exist.
    pub fn add_message_with_attachment(
        &self,
        mailbox: &str,
        message_id: &str,
        subject: &str,
        body: &str,
    ) -> u32 {
        let mut spec = Spec::new(message_id, subject).with_attachment();
        body.clone_into(&mut spec.body);
        self.server.add(mailbox, &spec)
    }

    /// Adds a complete raw RFC 5322 message to `mailbox`. Returns its UID.
    ///
    /// # Panics
    ///
    /// If the mailbox does not exist.
    pub fn add_raw_message(&self, mailbox: &str, raw: &[u8]) -> u32 {
        self.server.add_raw(mailbox, raw)
    }

    /// Whether any command with this verb (for example `STORE`) was received.
    pub fn received(&self, verb: &str) -> bool {
        self.server.with(|s| {
            s.commands.iter().any(|c| {
                c.split_whitespace()
                    .take(3)
                    .any(|w| w.eq_ignore_ascii_case(verb))
            })
        })
    }

    /// How many commands received start with `prefix` (for example `UID FETCH`).
    pub fn count(&self, prefix: &str) -> usize {
        self.server
            .with(|s| s.commands.iter().filter(|c| c.starts_with(prefix)).count())
    }

    /// The commands received that start with `prefix`, as received (a
    /// literal's bytes included after its `{n}` marker).
    pub fn commands_starting(&self, prefix: &str) -> Vec<String> {
        self.server.with(|s| {
            s.commands
                .iter()
                .filter(|c| c.starts_with(prefix))
                .cloned()
                .collect()
        })
    }

    /// Removes message `uid` from `mailbox`, as another program's expunge.
    ///
    /// # Panics
    ///
    /// If the mailbox does not exist.
    pub fn expunge(&self, mailbox: &str, uid: u32) {
        self.server.expunge(mailbox, uid);
    }

    /// The UIDs in `mailbox`, ascending.
    ///
    /// # Panics
    ///
    /// If the mailbox does not exist.
    pub fn uids(&self, mailbox: &str) -> Vec<u32> {
        self.server.uids(mailbox)
    }

    /// The flags of message `uid` in `mailbox`, or `None` if it is not there.
    ///
    /// # Panics
    ///
    /// If the mailbox does not exist.
    pub fn flags(&self, mailbox: &str, uid: u32) -> Option<Vec<String>> {
        self.server.flags(mailbox, uid)
    }

    /// Replaces the flags of message `uid` in `mailbox`, as another mail program
    /// would (WeMailIt sees it at its next sync).
    ///
    /// # Panics
    ///
    /// If the mailbox or the message does not exist.
    pub fn set_flags(&self, mailbox: &str, uid: u32, flags: &[&str]) {
        self.server.set_flags(mailbox, uid, flags);
    }

    /// Adds an empty mailbox, with a SPECIAL-USE attribute such as `\Archive`.
    pub fn add_mailbox(&self, name: &str, special_use: Option<&'static str>) {
        self.server.add_mailbox(name, special_use);
    }

    /// With `true`, `SELECT` leaves `\*` out of `PERMANENTFLAGS` and lists only
    /// the keywords the mailbox's messages already have, as a Dovecot folder
    /// that keeps no new keywords (tags); `false` goes back to keeping all.
    pub fn refuse_new_keywords(&self, refuse: bool) {
        self.server.with(|s| {
            s.permanent_flags = if refuse {
                crate::imap::fake::PermanentFlags::KeywordsListed
            } else {
                crate::imap::fake::PermanentFlags::All
            };
        });
    }

    /// With `true`, `SELECT` of `mailbox` answers `[READ-ONLY]` (a folder
    /// shared without write access) and every change there is refused;
    /// `false` makes it writable again.
    pub fn set_mailbox_read_only(&self, mailbox: &str, read_only: bool) {
        self.server.with(|s| {
            s.read_only.retain(|m| m != mailbox);
            if read_only {
                s.read_only.push(mailbox.to_owned());
            }
        });
    }

    /// Answers the next command with this verb (for example `UID MOVE`) with
    /// `status` (for example `NO [NOPERM] Denied`) without carrying it out.
    pub fn fail_next(&self, verb: &str, status: &str) {
        self.server
            .with(|s| s.fail.push((verb.to_owned(), status.to_owned())));
    }

    /// Stalls the next command with this verb (for example `LIST`) before
    /// answering it. Returns two notifiers: the first is notified when the command
    /// has arrived, notify the second to let it be answered.
    pub fn hold(
        &self,
        verb: &str,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        let hold = crate::imap::fake::Hold::new(verb);
        let pair = (hold.reached.clone(), hold.release.clone());
        self.server.with(|s| s.hold = Some(hold));
        pair
    }

    /// Successful logins so far.
    pub fn logins(&self) -> u32 {
        self.server.with(|s| s.logins)
    }

    /// Every password offered in a login so far, right or wrong.
    pub fn passwords_offered(&self) -> Vec<String> {
        self.server.with(|s| s.passwords.clone())
    }

    /// TCP connections accepted so far.
    pub fn connections(&self) -> u32 {
        self.server.with(|s| s.connections)
    }

    /// From now on answers every login with `reply` (for example
    /// `NO [UNAVAILABLE] Try again later`), whatever the credentials; `None`
    /// checks them again.
    pub fn set_login_reply(&self, reply: Option<&str>) {
        let reply = reply.map(str::to_owned);
        self.server.with(|s| s.login_reply = reply);
    }
}

/// A local HTTPS site on `127.0.0.1` that publishes mail settings files (account
/// setup from an email address, [`crate::autoconfig`]), answering by path (404
/// otherwise). Its certificate names the hosts given to [`Self::start`].
///
/// An engine reaches it only with [`TestHooks::allow_feed_loopback_port`] (its
/// port) and [`TestHooks::with_feed_names`] (the names pointing at
/// `127.0.0.1`), and trusts it with [`TestHooks::trust_roots`]
/// ([`Self::certificate_der`]).
pub struct FakeSettingsSite {
    port: u16,
    cert: Vec<u8>,
    files: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    hold: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl std::fmt::Debug for FakeSettingsSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeSettingsSite")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl FakeSettingsSite {
    /// Starts the site with a certificate for `hosts`.
    ///
    /// # Panics
    ///
    /// If the listener cannot be bound or the certificate cannot be made.
    pub async fn start(hosts: &[&str]) -> Self {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let cert = TestCert::new(hosts);
        let acceptor = tokio_rustls::TlsAcceptor::from(cert.server_config.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let files: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>> =
            Arc::default();
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (served, counted, waiting) = (
            Arc::clone(&files),
            Arc::clone(&requests),
            Arc::clone(&paused),
        );
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let served = Arc::clone(&served);
                let counted = Arc::clone(&counted);
                let waiting = Arc::clone(&waiting);
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    counted.fetch_add(1, Ordering::SeqCst);
                    if waiting.load(Ordering::SeqCst) {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        return;
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                    let body = served.lock().unwrap().get(&path).cloned();
                    let out = match body {
                        Some(body) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\
                                 Connection: close\r\n\r\n"
                            .to_owned(),
                    };
                    let _ = tls.write_all(out.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Self {
            port,
            cert: cert.cert.to_vec(),
            files,
            requests,
            hold: paused,
        }
    }

    /// The TCP port it listens on (on `127.0.0.1`).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The site certificate (DER).
    pub fn certificate_der(&self) -> &[u8] {
        &self.cert
    }

    /// Serves `body` at `path` (with its query, exactly as requested).
    ///
    /// # Panics
    ///
    /// If a previous request panicked while holding the table.
    pub fn serve(&self, path: &str, body: &str) {
        self.files
            .lock()
            .unwrap()
            .insert(path.to_owned(), body.to_owned());
    }

    /// Requests received so far.
    pub fn requests(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// While `true`, requests are read and then never answered.
    pub fn hold(&self, hold: bool) {
        self.hold.store(hold, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A running fake ManageSieve server (the filter service, STARTTLS on
/// `127.0.0.1`). It stops when the test's Tokio runtime ends.
///
/// Point an engine at it with [`TestHooks::with_sieve_port`] (the account's
/// mail host must be `127.0.0.1`) and trust [`FakeManageSieve::certificate_der`]
/// with [`TestHooks::trust_roots`]. A script containing `BROKEN` is refused, one
/// containing `WARN` gets warnings, one larger than the quota (100 000 bytes)
/// is refused as over quota. It announces `MAXREDIRECTS 4`.
pub struct FakeManageSieve {
    server: crate::managesieve::fake::FakeSieve,
    cert: Vec<u8>,
}

impl std::fmt::Debug for FakeManageSieve {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeManageSieve")
            .field("port", &self.server.port)
            .finish_non_exhaustive()
    }
}

impl FakeManageSieve {
    /// Starts a server that accepts `user` with `password` and offers the Sieve
    /// `extensions` (space-separated; `None`: Dovecot Pigeonhole's usual list,
    /// with `mime`).
    ///
    /// # Panics
    ///
    /// If the listener cannot be bound or the certificate cannot be made.
    pub async fn start(user: &str, password: &str, extensions: Option<&str>) -> Self {
        use crate::managesieve::fake::{FakeSieve, FakeSieveConfig};
        let cert = TestCert::new(&["127.0.0.1", "localhost"]);
        let defaults = FakeSieveConfig::default();
        let config = FakeSieveConfig {
            tls: FakeTls::StartTls(cert.server_config.clone()),
            user: user.to_owned(),
            password: password.to_owned(),
            extensions: extensions.map_or(defaults.extensions.clone(), str::to_owned),
            ..defaults
        };
        let server = FakeSieve::start(config).await;
        Self {
            server,
            cert: cert.cert.to_vec(),
        }
    }

    /// The TCP port it listens on (on `127.0.0.1`).
    pub fn port(&self) -> u16 {
        self.server.port
    }

    /// The server certificate (DER).
    pub fn certificate_der(&self) -> &[u8] {
        &self.cert
    }

    /// The scripts, by name.
    pub fn scripts(&self) -> std::collections::BTreeMap<String, Vec<u8>> {
        self.server.with(|s| s.scripts.clone())
    }

    /// The active script's name.
    pub fn active(&self) -> Option<String> {
        self.server.with(|s| s.active.clone())
    }

    /// Stores `script` as `name` (as another program would), and makes it
    /// active if `active`.
    pub fn put(&self, name: &str, script: &[u8], active: bool) {
        self.server.with(|s| {
            s.scripts.insert(name.to_owned(), script.to_vec());
            if active {
                s.active = Some(name.to_owned());
            }
        });
    }

    /// Sets the largest script accepted.
    pub fn set_quota(&self, bytes: usize) {
        self.server.with(|s| s.quota = bytes);
    }

    /// Command names received so far, in order (for example `PUTSCRIPT`).
    pub fn commands(&self) -> Vec<String> {
        self.server.with(|s| s.commands.clone())
    }

    /// Answers a correct sign-in with `reply` instead (for example
    /// `NO "Sieve is off"`); `None` accepts it again.
    pub fn set_auth_reply(&self, reply: Option<&str>) {
        let reply = reply.map(str::to_owned);
        self.server.with(|s| s.auth_reply = reply);
    }

    /// Waits `wait` before answering (and carrying out) each command named
    /// `command` (for example `SETACTIVE`, upper case); `None` answers at
    /// once again.
    pub fn stall(&self, command: Option<(&str, std::time::Duration)>) {
        let stall = command.map(|(c, wait)| (c.to_owned(), wait));
        self.server.with(|s| s.stall = stall);
    }
}

/// What a [`FakeSmtp`] does besides accepting mail.
#[derive(Debug, Clone, Default)]
pub struct FakeSmtpOptions {
    /// Accepted `(user, password)` pairs for `AUTH PLAIN` / `AUTH LOGIN`.
    pub users: Vec<(String, String)>,
    /// `(address, reply line)`: `RCPT TO` replies for specific recipients, for
    /// example `("x@example.net", "550 5.1.1 No such user")`.
    pub reject: Vec<(String, String)>,
    /// Close the connection after the message data instead of answering (the
    /// client cannot know whether the message was taken). The message is not
    /// recorded.
    pub drop_after_data: bool,
    /// `SIZE` limit to announce (default: 10 MiB).
    pub size: Option<u64>,
    /// Stall the answer to the message data (after recording it) until released;
    /// see [`FakeSmtp::held`].
    pub hold_after_data: bool,
    /// Reply to every `AUTH` that carries credentials instead of checking them,
    /// for example `"454 4.7.0 Temporary authentication failure"`.
    pub auth_reply: Option<String>,
}

/// A message a [`FakeSmtp`] accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSmtpMessage {
    /// The `MAIL FROM` address.
    pub from: String,
    /// The accepted `RCPT TO` addresses.
    pub recipients: Vec<String>,
    /// The message as transmitted, after dot-unstuffing.
    pub data: Vec<u8>,
}

/// A running fake SMTP submission server (implicit TLS on `127.0.0.1`). It stops
/// when the test's Tokio runtime ends.
pub struct FakeSmtp {
    server: crate::smtp::fake::FakeSmtpServer,
    cert: Vec<u8>,
    hold: Option<(
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    )>,
}

impl std::fmt::Debug for FakeSmtp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeSmtp")
            .field("port", &self.server.port)
            .finish_non_exhaustive()
    }
}

impl FakeSmtp {
    /// Starts a server with a fresh self-signed certificate for `127.0.0.1` and `localhost`.
    ///
    /// # Panics
    ///
    /// If the listener cannot be bound or the certificate cannot be made.
    pub async fn start(options: FakeSmtpOptions) -> Self {
        use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
        let cert = TestCert::new(&["127.0.0.1", "localhost"]);
        let hold = options
            .hold_after_data
            .then(|| crate::imap::fake::Hold::new("DATA"));
        let notifiers = hold
            .as_ref()
            .map(|h| (h.reached.clone(), h.release.clone()));
        let config = FakeSmtpConfig {
            tls: FakeTls::Implicit(cert.server_config.clone()),
            // The built-in pair is unusable; users come from the options.
            user: "\u{0}unused".into(),
            password: "\u{0}unused".into(),
            users: options.users,
            size: options.size.or(Some(10 * 1024 * 1024)),
            reject: options.reject,
            drop_after_data: options.drop_after_data,
            hold_after_data: hold,
            auth_reply: options.auth_reply,
            ..FakeSmtpConfig::default()
        };
        let server = FakeSmtpServer::start(config).await;
        Self {
            server,
            cert: cert.cert.to_vec(),
            hold: notifiers,
        }
    }

    /// The TCP port it listens on (on `127.0.0.1`).
    pub fn port(&self) -> u16 {
        self.server.port
    }

    /// The server certificate (DER).
    pub fn certificate_der(&self) -> &[u8] {
        &self.cert
    }

    /// Messages accepted so far.
    pub fn messages(&self) -> Vec<FakeSmtpMessage> {
        self.server
            .messages()
            .into_iter()
            .map(|m| FakeSmtpMessage {
                from: m.from,
                recipients: m.recipients,
                data: m.data,
            })
            .collect()
    }

    /// Successful logins so far.
    pub fn logins(&self) -> u32 {
        self.server.with(|s| s.logins)
    }

    /// TCP connections accepted so far.
    pub fn connections(&self) -> u32 {
        self.server.with(|s| s.connections)
    }

    /// With [`FakeSmtpOptions::hold_after_data`]: the first notifier is notified
    /// when a message has arrived and its answer is held; notify the second to let
    /// it be answered.
    pub fn held(
        &self,
    ) -> Option<(
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    )> {
        self.hold.clone()
    }
}

/// A running fake contacts (CardDAV) server, shaped like `SOGo` as Mailcow
/// serves it, over TLS on `127.0.0.1` with a fresh self-signed certificate.
/// It accepts one user and password. Tell the engine its port with
/// [`TestHooks::with_dav_port`] and trust its certificate with
/// [`TestHooks::trust_roots`]; the account's mail host must be `127.0.0.1`
/// (the DAV service is only ever looked for on the account's own host). It
/// stops when dropped.
pub struct FakeContacts {
    dav: crate::dav::fake::FakeDav,
    cert: Vec<u8>,
}

impl std::fmt::Debug for FakeContacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeContacts")
            .field("port", &self.dav.port)
            .finish_non_exhaustive()
    }
}

impl FakeContacts {
    /// Starts a server that accepts `user` with `password` and has no
    /// address books yet.
    ///
    /// # Panics
    ///
    /// If the listener cannot be bound or the certificate cannot be made.
    pub async fn start(user: &str, password: &str) -> Self {
        use crate::dav::fake::{DavState, FakeDav};
        let cert = TestCert::new(&["127.0.0.1", "localhost"]);
        let state = DavState {
            user: user.to_owned(),
            password: password.to_owned(),
            ..DavState::default()
        };
        let dav = FakeDav::start(Some(cert.server_config.clone()), state).await;
        Self {
            dav,
            cert: cert.cert.to_vec(),
        }
    }

    /// The TCP port it listens on (on `127.0.0.1`).
    pub fn port(&self) -> u16 {
        self.dav.port
    }

    /// The server certificate (DER).
    pub fn certificate_der(&self) -> &[u8] {
        &self.cert
    }

    /// Adds an address book named `name`; returns its path (pass it to
    /// [`FakeContacts::put_card`]).
    pub fn add_book(&self, slug: &str, name: &str) -> String {
        self.dav
            .add_collection(crate::dav::DavKind::Contacts, slug, name)
    }

    /// Makes the address book at `path` read-only for the user.
    ///
    /// # Panics
    ///
    /// If there is no such address book.
    pub fn set_read_only(&self, path: &str) {
        self.dav.with(|s| {
            let book = s.collections.iter_mut().find(|c| c.path == path).unwrap();
            book.read_only = true;
        });
    }

    /// Adds or changes the card `name` (for example `ada.vcf`) of the
    /// address book at `path`.
    ///
    /// # Panics
    ///
    /// If there is no such address book.
    pub fn put_card(&self, path: &str, name: &str, vcard: &[u8]) {
        self.dav.put_item(path, name, vcard);
    }

    /// Adds a calendar (events and tasks) named `name`, with the server
    /// colour `color` (`#rrggbb`) when given; returns its path (pass it to
    /// [`FakeContacts::put_event`]). The same server is the calendar
    /// (CalDAV) service.
    pub fn add_calendar(&self, slug: &str, name: &str, color: Option<&str>) -> String {
        let path = self
            .dav
            .add_collection(crate::dav::DavKind::Calendar, slug, name);
        let color = color.map(str::to_owned);
        self.dav.with(|s| {
            if let Some(c) = s.collections.iter_mut().find(|c| c.path == path) {
                c.color = color;
            }
        });
        path
    }

    /// Adds or changes the iCalendar item `name` (for example `standup.ics`)
    /// of the calendar at `path`.
    ///
    /// # Panics
    ///
    /// If there is no such calendar.
    pub fn put_event(&self, path: &str, name: &str, ics: &[u8]) {
        self.dav.put_item(path, name, ics);
    }

    /// Removes the item `name` of the collection at `path`.
    pub fn delete_item(&self, path: &str, name: &str) {
        self.dav.delete_item(path, name);
    }

    /// From now on, every `PUT` and `DELETE` of the item at `path` (its
    /// collection's path and its name) is answered `500` and changes nothing
    /// (a write whose answer never came).
    pub fn fail_writes_to(&self, path: &str) {
        use crate::dav::fake::Canned;
        for method in ["PUT", "DELETE"] {
            self.dav.canned(method, path, Canned::status(500));
        }
    }

    /// Writes are answered as usual again (after
    /// [`FakeContacts::fail_writes_to`]).
    pub fn answer_writes(&self) {
        self.dav.with(|s| {
            s.canned
                .retain(|(method, _), _| method != "PUT" && method != "DELETE");
        });
    }

    /// From now on, every `MOVE` is answered `status` and moves nothing (a
    /// calendar server that does not move items between calendars); `None`:
    /// items are moved again.
    pub fn refuse_moves(&self, status: Option<u16>) {
        self.dav.with(|s| s.refuse_move = status);
    }

    /// The calendar service answers busy times for `address` (RFC 6638
    /// free/busy): `lines` are the content lines of its `VFREEBUSY` (for
    /// example `FREEBUSY;FBTYPE=BUSY:20261203T090000Z/20261203T100000Z\r\n`),
    /// and anything else a test wants the answer to carry. People not set
    /// are answered as unknown to the server.
    pub fn set_free_busy(&self, address: &str, lines: &str) {
        let (address, lines) = (address.to_lowercase(), lines.to_owned());
        self.dav.with(|s| {
            s.free_busy.insert(address, lines);
        });
    }

    /// From now on, busy-time questions are answered `status` (`None`: as
    /// usual again).
    pub fn refuse_free_busy(&self, status: Option<u16>) {
        self.dav.with(|s| s.refuse_free_busy = status);
    }

    /// From now on, the calendar service names no schedule outbox (it does
    /// not answer busy-time questions); `true` names it again.
    pub fn offer_free_busy(&self, offered: bool) {
        self.dav.with(|s| s.schedule_outbox = offered);
    }

    /// The busy-time questions received so far (the bodies of the `POST`s).
    pub fn free_busy_questions(&self) -> Vec<String> {
        self.dav
            .log()
            .into_iter()
            .filter(|l| l.method == "POST")
            .map(|l| l.body)
            .collect()
    }

    /// From now on, no contacts service is found: the well-known address
    /// and the `SOGo` root answer `404`.
    pub fn hide_service(&self) {
        self.dav.with(|s| {
            s.well_known = crate::dav::fake::WellKnown::NotFound;
            s.sogo = false;
        });
    }

    /// Accepts `password` (only) from now on.
    pub fn set_password(&self, password: &str) {
        let password = password.to_owned();
        self.dav.with(|s| s.password = password);
    }

    /// Accepts `user` with `password` (only) from now on: the same address
    /// books then sync into a second person's account too, so tests can
    /// give two people address books of their own.
    pub fn set_user(&self, user: &str, password: &str) {
        let (user, password) = (user.to_owned(), password.to_owned());
        self.dav.with(|s| {
            s.user = user;
            s.password = password;
        });
    }

    /// Requests received so far.
    pub fn requests(&self) -> usize {
        self.dav.log().len()
    }

    /// The items of the collection at `path`: name → body.
    ///
    /// # Panics
    ///
    /// If there is no such collection.
    pub fn items(&self, path: &str) -> std::collections::BTreeMap<String, Vec<u8>> {
        self.dav.with(|s| {
            s.collections
                .iter()
                .find(|c| c.path == path)
                .unwrap()
                .items
                .iter()
                .map(|(name, (_, body))| (name.clone(), body.clone()))
                .collect()
        })
    }

    /// The writes received so far (`PUT`, `DELETE` and `MOVE`), each as its
    /// method and path.
    pub fn writes(&self) -> Vec<(String, String)> {
        self.dav
            .log()
            .into_iter()
            .filter(|l| matches!(l.method.as_str(), "PUT" | "DELETE" | "MOVE"))
            .map(|l| (l.method, l.path))
            .collect()
    }

    /// Every request so far only read (`PROPFIND`, `REPORT`, `GET`).
    pub fn only_reads(&self) -> bool {
        self.dav
            .log()
            .iter()
            .all(|l| matches!(l.method.as_str(), "PROPFIND" | "REPORT" | "GET"))
    }
}
