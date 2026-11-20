//! Test support for other crates (the `test-support` feature only).
//!
//! The engine's own tests use an in-process fake IMAP server. This module makes it
//! reachable from the server crate's integration tests, so they can exercise
//! Mailbox Login and the mail routes against a real IMAP conversation over TLS
//! without any production switch that weakens TLS or the connect policy:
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
        let cert = TestCert::new(&["127.0.0.1"]);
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
