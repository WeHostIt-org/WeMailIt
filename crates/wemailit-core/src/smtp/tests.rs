//! SMTP client tests against the in-process fake server ([`super::fake`]).

use base64::Engine as _;

use super::client::{SmtpConnector, SmtpSession};
use super::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::compose::{compose, ComposeEnv, Composed, Draft, Threading};
use crate::config::{ServerEndpoint, TransportSecurity};
use crate::error::Error;
use crate::imap::fake::{FakeTls, TestCert};
use crate::model::EmailAddress;
use crate::secret::Secret;
use crate::tls::{config_with_roots, TlsSource};

fn addr(address: &str) -> EmailAddress {
    EmailAddress {
        name: None,
        address: address.to_owned(),
    }
}

fn message(draft: &Draft) -> Composed {
    let identity = EmailAddress {
        name: Some("Ada".into()),
        address: "ada@example.org".into(),
    };
    compose(
        draft,
        &identity,
        &Threading::default(),
        &ComposeEnv::now().unwrap(),
    )
    .unwrap()
}

fn simple() -> Composed {
    message(&Draft {
        to: vec![addr("bob@example.org")],
        cc: vec![addr("carol@example.org")],
        subject: "Hi".into(),
        text: "Hello\n.hidden line\n..two dots\n.\nend".into(),
        ..Draft::default()
    })
}

fn plain_connector() -> SmtpConnector {
    SmtpConnector::for_tests(TlsSource::Platform, true)
}

fn endpoint(port: u16, security: TransportSecurity) -> ServerEndpoint {
    ServerEndpoint::new("127.0.0.1", port, security)
}

async fn plain_session(config: FakeSmtpConfig) -> (FakeSmtpServer, SmtpSession) {
    let server = FakeSmtpServer::start(config).await;
    let session = plain_connector()
        .connect(&endpoint(server.port, TransportSecurity::None))
        .await
        .unwrap();
    (server, session)
}

fn password() -> Secret {
    Secret::from(FakeSmtpConfig::default().password.as_str())
}

#[tokio::test]
async fn sends_with_auth_plain_and_dot_stuffing() {
    let (server, mut session) = plain_session(FakeSmtpConfig::default()).await;
    assert!(session.extensions().smtputf8);
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    let msg = simple();
    let delivery = session.send(&msg).await.unwrap();
    session.quit().await;
    assert_eq!(delivery.accepted, ["bob@example.org", "carol@example.org"]);
    assert_eq!(
        delivery.rejected,
        [] as [crate::model::RejectedRecipient; 0]
    );

    let received = server.messages();
    assert_eq!(received.len(), 1);
    let r = &received[0];
    assert_eq!(r.from, "ada@example.org");
    assert_eq!(r.params, format!("SIZE={}", msg.raw.len()));
    assert_eq!(r.recipients, ["bob@example.org", "carol@example.org"]);
    assert_eq!(r.data, msg.raw, "unstuffed data is the message");
    let wire = String::from_utf8(r.wire.clone()).unwrap();
    assert!(
        wire.contains("\r\n..hidden line\r\n...two dots\r\n..\r\nend\r\n"),
        "{wire}"
    );

    let commands = server.commands();
    assert!(commands[0].starts_with("EHLO [127.0.0.1]"), "{commands:?}");
    assert!(commands.contains(&"AUTH PLAIN".to_owned()));
    assert_eq!(commands.last().map(String::as_str), Some("QUIT"));
}

#[tokio::test]
async fn falls_back_to_auth_login() {
    let (server, mut session) = plain_session(FakeSmtpConfig {
        auth: vec!["LOGIN"],
        password: "pässwörd".into(),
        ..FakeSmtpConfig::default()
    })
    .await;
    session
        .authenticate("ada@example.org", &Secret::from("pässwörd"))
        .await
        .unwrap();
    session.send(&simple()).await.unwrap();
    assert!(server.commands().contains(&"AUTH LOGIN".to_owned()));
    assert_eq!(server.with(|s| s.logins), 1);
}

#[tokio::test]
async fn wrong_password_fails_without_leaking_it() {
    for mechanisms in [vec!["PLAIN"], vec!["LOGIN"]] {
        let (server, mut session) = plain_session(FakeSmtpConfig {
            auth: mechanisms,
            ..FakeSmtpConfig::default()
        })
        .await;
        let wrong = "wrong-Pa55word-xyz";
        let err = session
            .authenticate("ada@example.org", &Secret::from(wrong))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::AuthenticationFailed(_)), "{err:?}");
        let encoded = base64::engine::general_purpose::STANDARD.encode(wrong);
        for text in [
            err.to_string(),
            format!("{err:?}"),
            format!("{session:?}"),
            server.commands().join("\n"),
        ] {
            assert!(!text.contains(wrong) && !text.contains(&encoded), "{text}");
        }
        // Mail is refused without authentication.
        let err = session.send(&simple()).await.unwrap_err();
        assert!(
            matches!(err, Error::SmtpRejected { code: 530, .. }),
            "{err:?}"
        );
        assert_eq!(server.messages(), [] as [super::fake::Received; 0]);
    }
}

#[tokio::test]
async fn no_supported_mechanism_is_an_auth_error() {
    let (_server, mut session) = plain_session(FakeSmtpConfig {
        auth: vec!["CRAM-MD5"],
        ..FakeSmtpConfig::default()
    })
    .await;
    let err = session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap_err();
    // A server configuration problem, not a wrong password.
    assert!(matches!(err, Error::AuthUnavailable(_)), "{err:?}");
}

#[tokio::test]
async fn reports_rejected_recipients_individually() {
    let (server, mut session) = plain_session(FakeSmtpConfig {
        reject: vec![(
            "bob@example.org".into(),
            "550 5.1.1 <bob@example.org>: Recipient\u{7} address rejected".into(),
        )],
        ..FakeSmtpConfig::default()
    })
    .await;
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    let delivery = session.send(&simple()).await.unwrap();
    assert_eq!(delivery.accepted, ["carol@example.org"]);
    assert_eq!(delivery.rejected.len(), 1);
    let rejected = &delivery.rejected[0];
    assert_eq!(rejected.address, "bob@example.org");
    assert_eq!(rejected.code, 550);
    assert!(rejected.reason.starts_with("5.1.1"), "{rejected:?}");
    assert!(!rejected.reason.chars().any(char::is_control));
    assert_eq!(server.messages()[0].recipients, ["carol@example.org"]);
}

#[tokio::test]
async fn all_recipients_rejected_sends_nothing() {
    let reject = |a: &str| (a.to_owned(), "550 5.1.1 unknown".to_owned());
    let (server, mut session) = plain_session(FakeSmtpConfig {
        reject: vec![reject("bob@example.org"), reject("carol@example.org")],
        ..FakeSmtpConfig::default()
    })
    .await;
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    let err = session.send(&simple()).await.unwrap_err();
    let Error::RecipientsRejected(list) = err else {
        panic!("{err:?}")
    };
    assert_eq!(list.len(), 2);
    assert_eq!(server.messages(), [] as [super::fake::Received; 0]);
    let commands = server.commands();
    assert!(commands.contains(&"RSET".to_owned()));
    assert!(!commands.contains(&"DATA".to_owned()));
}

#[tokio::test]
async fn size_limit_and_smtputf8_are_checked_before_sending() {
    let (server, mut session) = plain_session(FakeSmtpConfig {
        size: Some(100),
        smtputf8: false,
        ..FakeSmtpConfig::default()
    })
    .await;
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    let err = session.send(&simple()).await.unwrap_err();
    assert!(
        matches!(err, Error::MessageTooLarge { limit: 100, .. }),
        "{err:?}"
    );
    let utf8 = message(&Draft {
        to: vec![addr("jürgen@example.org")],
        ..Draft::default()
    });
    let err = session.send(&utf8).await.unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
    assert!(!server.commands().iter().any(|c| c.starts_with("MAIL")));
}

#[tokio::test]
async fn smtputf8_parameter_is_sent_when_needed() {
    let (server, mut session) = plain_session(FakeSmtpConfig::default()).await;
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    let utf8 = message(&Draft {
        to: vec![addr("jürgen@bücher.example")],
        ..Draft::default()
    });
    session.send(&utf8).await.unwrap();
    let r = &server.messages()[0];
    assert!(r.params.contains("SMTPUTF8"), "{}", r.params);
    assert!(r.params.contains("BODY=8BITMIME"), "{}", r.params);
    assert_eq!(r.recipients, ["jürgen@bücher.example"]);
}

#[tokio::test]
async fn rejected_and_unconfirmed_data() {
    let (_server, mut session) = plain_session(FakeSmtpConfig {
        data_reply: Some("554 5.7.1 Spam message rejected".into()),
        ..FakeSmtpConfig::default()
    })
    .await;
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    let err = session.send(&simple()).await.unwrap_err();
    assert!(
        matches!(err, Error::SmtpRejected { code: 554, .. }),
        "{err:?}"
    );

    // The connection drops after the data: the outcome is unknown.
    let (_server, mut session) = plain_session(FakeSmtpConfig {
        drop_after_data: true,
        ..FakeSmtpConfig::default()
    })
    .await;
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    let err = session.send(&simple()).await.unwrap_err();
    assert!(matches!(err, Error::SendOutcomeUnknown(_)), "{err:?}");
}

// ------------------------------------------------------------------- TLS paths

fn tls_connector(cert: &TestCert) -> SmtpConnector {
    SmtpConnector::for_tests(
        TlsSource::Fixed(config_with_roots(vec![cert.cert.clone()]).unwrap()),
        false,
    )
}

#[tokio::test]
async fn starttls_upgrades_before_authenticating() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSmtpServer::start(FakeSmtpConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        ..FakeSmtpConfig::default()
    })
    .await;
    let mut session = tls_connector(&cert)
        .connect(&endpoint(server.port, TransportSecurity::StartTls))
        .await
        .unwrap();
    // AUTH is only offered after the upgrade; the extensions were read again.
    assert_ne!(session.extensions().auth, [] as [String; 0]);
    assert!(!session.extensions().starttls);
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    session.send(&simple()).await.unwrap();
    let commands = server.commands();
    let starttls = commands.iter().position(|c| c == "STARTTLS").unwrap();
    let auth = commands.iter().position(|c| c.starts_with("AUTH")).unwrap();
    assert!(starttls < auth, "{commands:?}");
    assert!(commands[starttls + 1].starts_with("EHLO"), "{commands:?}");
    assert!(server.messages()[0].over_tls);
}

#[tokio::test]
async fn starttls_missing_refused_or_tampered_is_refused() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let cases = [
        // A plain server (or a downgrade attack stripping STARTTLS).
        FakeSmtpConfig::default(),
        FakeSmtpConfig {
            tls: FakeTls::StartTls(cert.server_config.clone()),
            advertise_starttls: false,
            ..FakeSmtpConfig::default()
        },
        FakeSmtpConfig {
            tls: FakeTls::StartTls(cert.server_config.clone()),
            starttls_reply: Some("454 4.7.0 TLS not available".into()),
            ..FakeSmtpConfig::default()
        },
        // Plaintext injected after the 220 reply, ahead of the handshake.
        FakeSmtpConfig {
            tls: FakeTls::StartTls(cert.server_config.clone()),
            inject_after_starttls: Some("250 injected\r\n".into()),
            ..FakeSmtpConfig::default()
        },
    ];
    for config in cases {
        let server = FakeSmtpServer::start(config).await;
        let err = tls_connector(&cert)
            .connect(&endpoint(server.port, TransportSecurity::StartTls))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Insecure(_)), "{err:?}");
        assert!(
            !server.commands().iter().any(|c| c.starts_with("AUTH")),
            "{:?}",
            server.commands()
        );
    }
}

#[tokio::test]
async fn implicit_tls_verifies_the_certificate() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSmtpServer::start(FakeSmtpConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        ..FakeSmtpConfig::default()
    })
    .await;
    let mut session = tls_connector(&cert)
        .connect(&endpoint(server.port, TransportSecurity::Tls))
        .await
        .unwrap();
    session
        .authenticate("ada@example.org", &password())
        .await
        .unwrap();
    session.send(&simple()).await.unwrap();
    assert!(server.messages()[0].over_tls);

    // A certificate for another name, or an untrusted one, is rejected.
    let other = TestCert::new(&["mail.other.example"]);
    let server = FakeSmtpServer::start(FakeSmtpConfig {
        tls: FakeTls::Implicit(other.server_config.clone()),
        ..FakeSmtpConfig::default()
    })
    .await;
    for connector in [tls_connector(&other), tls_connector(&cert)] {
        let err = connector
            .connect(&endpoint(server.port, TransportSecurity::Tls))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Tls(_)), "{err:?}");
    }
    assert_eq!(server.commands(), [] as [String; 0]);
}

#[tokio::test]
async fn plaintext_is_refused_without_the_test_switch() {
    let server = FakeSmtpServer::start(FakeSmtpConfig::default()).await;
    let err = SmtpConnector::for_tests(TlsSource::Platform, false)
        .connect(&endpoint(server.port, TransportSecurity::None))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Insecure(_)), "{err:?}");
    assert_eq!(server.commands(), [] as [String; 0]);
}
