//! A server whose Mail Server is the engine's fake IMAP server (TLS on 127.0.0.1),
//! and optionally the engine's fake SMTP server for sending.
//!
//! The fakes come from `wemailit_core::testing` (the `test-support` feature, a
//! dev-dependency only). The server trusts their certificates through
//! `MailOptions::test_hooks`; everything else is production behaviour: the
//! administrator sets the Mail Server to `127.0.0.1:<port>` through the API, which
//! puts exactly that host and port on the connect policy's allow-list.

#![allow(dead_code)] // not every test binary uses every helper

use axum::http::StatusCode;
use serde_json::json;
use wemailit_core::testing::{FakeContacts, FakeImap, FakeSmtp, FakeSmtpOptions};
use wemailit_core::{HtmlWorker, TestHooks, WorkerCommand};
use wemailit_server::mail::MailOptions;

use super::{TestServer, ADMIN_EMAIL, ADMIN_PASSWORD};

/// Mailbox passwords used by the mail tests. Distinctive, so they can be searched
/// for in responses, logs and files.
pub const ADA: &str = "ada@example.com";
pub const ADA_PASSWORD: &str = "Mailbox-Secret-Ada-4q8Lr2";
pub const BEA: &str = "bea@example.org";
pub const BEA_PASSWORD: &str = "Mailbox-Secret-Bea-9w3Kp7";

/// Starts a fake IMAP server with Ada and Bea and one message (with the attachment
/// `a.pdf`), and a set-up server
/// whose Mail Server is that fake.
pub async fn start() -> (FakeImap, TestServer) {
    start_with_mail(|o| o).await
}

/// [`start`], with `mail` applied to the mail options.
pub async fn start_with_mail(
    mail: impl FnOnce(MailOptions) -> MailOptions,
) -> (FakeImap, TestServer) {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    fake.add_user(BEA, BEA_PASSWORD);
    fake.add_message_with_attachment(
        "INBOX",
        "<first@example.org>",
        "Quarterly Numbers",
        "Hello, the numbers are attached.",
    );
    let s = TestServer::builder().mail(mail(options(&fake))).build();
    s.set_up().await;
    point_mail_server(&s, fake.port()).await;
    (fake, s)
}

/// `o` with HTML mail sanitised by the server binary's own helper process
/// (`wemailit-server html-worker`), as the server runs it.
///
/// The tests that use it expect every display to finish, so the display
/// budget is the default plus four times the helper's measured start-up
/// ([`worker_start_up`]): on a machine busy with the whole workspace's tests a
/// debug build can take more than a second to start, which must not turn a
/// display into a time-out. The production default is unchanged.
pub fn process_worker(mut o: MailOptions) -> MailOptions {
    o.html_worker = HtmlWorker::Process(WorkerCommand::new(
        env!("CARGO_BIN_EXE_wemailit-server"),
        ["html-worker"],
    ));
    o.limits.html_time_budget += worker_start_up() * 4;
    // Nor is a slow computer a search that is too broad.
    o.limits.search_timeout = std::time::Duration::from_secs(20);
    o
}

/// The slowest of three starts of the server binary as an HTML helper that
/// exits at once (refusing an extra argument), measured once per test binary.
pub fn worker_start_up() -> std::time::Duration {
    static MEASURED: std::sync::OnceLock<std::time::Duration> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        (0..3)
            .map(|_| {
                let started = std::time::Instant::now();
                let _ = std::process::Command::new(env!("CARGO_BIN_EXE_wemailit-server"))
                    .args(["html-worker", "extra"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                started.elapsed()
            })
            .max()
            .unwrap_or_default()
    })
}

/// Mail options whose engine trusts `fake`'s certificate.
pub fn options(fake: &FakeImap) -> MailOptions {
    MailOptions {
        // No ManageSieve: the Filters routes find the filter service unavailable.
        test_hooks: fake
            .test_hooks()
            .unwrap()
            .with_sieve_port(closed_port())
            .with_dav_port(closed_port()),
        ..MailOptions::default()
    }
}

/// Sets the Mail Server to `127.0.0.1:port` (IMAP and SMTP, TLS) as the
/// administrator.
pub async fn point_mail_server(s: &TestServer, port: u16) {
    point_mail_servers(s, port, port).await;
}

/// Sets the Mail Server to IMAP `127.0.0.1:imap` and SMTP `127.0.0.1:smtp`
/// (both TLS) as the administrator.
pub async fn point_mail_servers(s: &TestServer, imap: u16, smtp: u16) {
    let mut a = s.client();
    assert_eq!(
        a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    // Mailbox Login checks passwords against the Mail Server: moving it needs
    // "Confirm It Is You".
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other",
                "imap": { "host": "127.0.0.1", "port": imap, "security": "tls" },
                "smtp": { "host": "127.0.0.1", "port": smtp, "security": "tls" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// A port nothing listens on (bound, then released).
pub fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// A fake IMAP server and a fake SMTP server (both TLS on 127.0.0.1) with Ada and
/// Bea, and a set-up server whose Mail Server is that pair.
pub struct MailFakes {
    pub imap: FakeImap,
    pub smtp: FakeSmtp,
}

/// [`start_with_smtp`] with a plain fake SMTP server.
pub async fn start_sending() -> (MailFakes, TestServer) {
    start_with_smtp(FakeSmtpOptions::default(), |o| o).await
}

/// Starts fake IMAP and SMTP servers (Ada and Bea on both unless `smtp.users` is
/// given; `smtp` adds the misbehaviour) and a server built with `mail` applied to mail options that
/// trust both certificates.
pub async fn start_with_smtp(
    smtp: FakeSmtpOptions,
    mail: impl FnOnce(MailOptions) -> MailOptions,
) -> (MailFakes, TestServer) {
    start_with(smtp, mail, |b| b).await
}

/// [`start_with_smtp`], with a hook for the server builder (for example
/// throttling numbers).
pub async fn start_with(
    smtp: FakeSmtpOptions,
    mail: impl FnOnce(MailOptions) -> MailOptions,
    builder: impl FnOnce(super::Builder) -> super::Builder,
) -> (MailFakes, TestServer) {
    start_full(smtp, None, mail, builder).await
}

/// [`start_sending`], with the contacts service of the mail host being
/// `contacts` (trusted, on its own port; the connect policy is the
/// production one: DAV only on the account's own mail host).
pub async fn start_with_contacts(contacts: &FakeContacts) -> (MailFakes, TestServer) {
    start_full(FakeSmtpOptions::default(), Some(contacts), |o| o, |b| b).await
}

/// [`start_with`], with an optional fake contacts service.
pub async fn start_full(
    smtp: FakeSmtpOptions,
    contacts: Option<&FakeContacts>,
    mail: impl FnOnce(MailOptions) -> MailOptions,
    builder: impl FnOnce(super::Builder) -> super::Builder,
) -> (MailFakes, TestServer) {
    start_trusting(smtp, contacts, &[], mail, builder).await
}

/// [`start_full`], also trusting the DER certificates `extra_roots` (a
/// test's own local https site).
pub async fn start_trusting(
    smtp: FakeSmtpOptions,
    contacts: Option<&FakeContacts>,
    extra_roots: &[Vec<u8>],
    mail: impl FnOnce(MailOptions) -> MailOptions,
    builder: impl FnOnce(super::Builder) -> super::Builder,
) -> (MailFakes, TestServer) {
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    imap.add_user(BEA, BEA_PASSWORD);
    imap.add_message_with_attachment(
        "INBOX",
        "<first@example.org>",
        "Quarterly Numbers",
        "Hello, the numbers are attached.",
    );
    let mut smtp = smtp;
    // Given users replace Ada and Bea (to make the SMTP sign-in fail).
    if smtp.users.is_empty() {
        smtp.users.push((ADA.to_owned(), ADA_PASSWORD.to_owned()));
        smtp.users.push((BEA.to_owned(), BEA_PASSWORD.to_owned()));
    }
    let smtp = FakeSmtp::start(smtp).await;
    let mut roots = vec![
        imap.certificate_der().to_vec(),
        smtp.certificate_der().to_vec(),
    ];
    if let Some(c) = contacts {
        roots.push(c.certificate_der().to_vec());
    }
    roots.extend(extra_roots.iter().cloned());
    let options = MailOptions {
        test_hooks: TestHooks::trust_roots(&roots)
            .unwrap()
            .with_sieve_port(closed_port())
            .with_dav_port(contacts.map_or_else(closed_port, FakeContacts::port)),
        ..MailOptions::default()
    };
    let s = builder(TestServer::builder().mail(mail(options))).build();
    s.set_up().await;
    point_mail_servers(&s, imap.port(), smtp.port()).await;
    (MailFakes { imap, smtp }, s)
}
