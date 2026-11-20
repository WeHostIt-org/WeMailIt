//! A server whose Mail Server is the engine's fake IMAP server (TLS on 127.0.0.1).
//!
//! The fake comes from `wemailit_core::testing` (the `test-support` feature, a
//! dev-dependency only). The server trusts its certificate through
//! `MailOptions::test_hooks`; everything else is production behaviour: the
//! administrator sets the Mail Server to `127.0.0.1:<port>` through the API, which
//! puts exactly that host and port on the connect policy's allow-list.

use axum::http::StatusCode;
use serde_json::json;
use wemailit_core::testing::FakeImap;
use wemailit_server::mail::MailOptions;

use super::{TestServer, ADMIN_EMAIL, ADMIN_PASSWORD};

/// Mailbox passwords used by the mail tests. Distinctive, so they can be searched
/// for in responses, logs and files.
pub const ADA: &str = "ada@example.com";
pub const ADA_PASSWORD: &str = "Mailbox-Secret-Ada-4q8Lr2";
pub const BEA: &str = "bea@example.org";
pub const BEA_PASSWORD: &str = "Mailbox-Secret-Bea-9w3Kp7";

/// Starts a fake IMAP server with Ada and Bea and one message, and a set-up server
/// whose Mail Server is that fake.
pub async fn start() -> (FakeImap, TestServer) {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    fake.add_user(BEA, BEA_PASSWORD);
    fake.add_message(
        "INBOX",
        "<first@example.org>",
        "Quarterly Numbers",
        "Hello, the numbers are attached.",
    );
    let s = TestServer::builder().mail(options(&fake)).build();
    s.set_up().await;
    point_mail_server(&s, fake.port()).await;
    (fake, s)
}

/// Mail options whose engine trusts `fake`'s certificate.
pub fn options(fake: &FakeImap) -> MailOptions {
    MailOptions {
        test_hooks: fake.test_hooks().unwrap(),
        ..MailOptions::default()
    }
}

/// Sets the Mail Server to `127.0.0.1:port` (IMAP and SMTP, TLS) as the
/// administrator.
pub async fn point_mail_server(s: &TestServer, port: u16) {
    let mut a = s.client();
    assert_eq!(
        a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other",
                "imap": { "host": "127.0.0.1", "port": port, "security": "tls" },
                "smtp": { "host": "127.0.0.1", "port": port, "security": "tls" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// A port nothing listens on (bound, then released).
pub fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}
