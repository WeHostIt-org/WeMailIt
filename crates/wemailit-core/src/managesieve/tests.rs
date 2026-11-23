//! ManageSieve client tests: the wire format on its own, hostile servers over
//! an in-memory stream (oversized literals, truncation, silence, trickling),
//! and every command against the fake server over TLS and STARTTLS.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

use super::fake::{q, FakeSieve, FakeSieveConfig};
use super::wire::{completion, tokenize, Command, Status, Token};
use super::*;
use crate::imap::fake::{FakeTls, TestCert};
use crate::tls::{config_with_roots, TlsSource};

const PASSWORD: &str = "correct \"horse\" battery\\staple";
const GREETING: &str = "\"IMPLEMENTATION\" \"Dovecot Pigeonhole\"\r\n\
                        \"SASL\" \"PLAIN\"\r\n\
                        \"SIEVE\" \"fileinto imap4flags copy mime\"\r\n\
                        \"VERSION\" \"1.0\"\r\n\
                        OK \"ready\"\r\n";

fn tokens(line: &str) -> crate::Result<Vec<Token>> {
    let mut out = Vec::new();
    let mut depth = 0;
    let literal = tokenize(line.as_bytes(), &mut out, &mut depth)?;
    assert_eq!(literal, None);
    Ok(out)
}

fn s(text: &str) -> Token {
    Token::Str(text.as_bytes().to_vec())
}

fn a(text: &str) -> Token {
    Token::Atom(text.into())
}

// ------------------------------------------------------------------ wire format

#[test]
fn tokenizer_reads_atoms_strings_and_codes() {
    assert_eq!(
        tokens(r#"NO (QUOTA/MAXSIZE) "too \"big\" \\ here""#).unwrap(),
        vec![
            a("NO"),
            Token::Open,
            a("QUOTA/MAXSIZE"),
            Token::Close,
            s(r#"too "big" \ here"#)
        ]
    );
    assert_eq!(
        tokens(r#""Projekte/Entwürfe" ACTIVE"#).unwrap(),
        vec![s("Projekte/Entwürfe"), a("ACTIVE")]
    );
    let mut out = Vec::new();
    let mut depth = 0;
    assert_eq!(
        tokenize(b"NO {42}", &mut out, &mut depth).unwrap(),
        Some(42)
    );
    out.clear();
    assert_eq!(tokenize(b"{7+}", &mut out, &mut depth).unwrap(), Some(7));
}

#[test]
fn tokenizer_is_strict() {
    for bad in [
        r#""unterminated"#,
        r#""bad \n escape""#,
        r#""\x""#,
        "OK \"a\"\"b\"",
        "{12345678901}",
        "{}",
        "{12a}",
        "{5} trailing",
        "((((( deep )))))",
        ")",
        "\"a\"atom",
        "OK *",
    ] {
        assert!(tokens(bad).is_err(), "{bad:?} was accepted");
    }
    let mut out = Vec::new();
    let mut depth = 0;
    assert!(tokenize(b"\"\xff\xfe\"", &mut out, &mut depth).is_err());
    assert!(tokenize(b"\"a\0b\"", &mut out, &mut depth).is_err());
    let long = format!("\"{}\"", "x".repeat(wire::MAX_QUOTED + 1));
    assert!(tokens(&long).is_err());
    let atom = "A".repeat(wire::MAX_ATOM + 1);
    assert!(tokens(&atom).is_err());
    let many = vec!["A"; 100].join(" ");
    assert!(tokens(&many).is_err());
}

#[test]
fn completions_carry_status_code_and_text() {
    let done = completion(&tokens(r#"OK (WARNINGS) "line 2: warning""#).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(done.status, Status::Ok);
    assert_eq!(done.code.as_deref(), Some("WARNINGS"));
    assert_eq!(done.text.as_deref(), Some(&b"line 2: warning"[..]));
    let done = completion(&tokens(r#"no (sasl "abc") "x""#).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(done.status, Status::No);
    assert_eq!(done.code.as_deref(), Some("SASL"));
    assert_eq!(done.code_args, vec![b"abc".to_vec()]);
    let done = completion(&tokens("BYE").unwrap()).unwrap().unwrap();
    assert_eq!(done.status, Status::Bye);
    assert_eq!(
        completion(&tokens(r#""SIEVE" "x""#).unwrap()).unwrap(),
        None
    );
    assert!(completion(&tokens(r#"OK "a" "b""#).unwrap()).is_err());
    assert!(completion(&tokens("OK ()").unwrap()).is_err());
}

#[test]
fn commands_quote_or_use_literals() {
    let bytes = |c: Command| String::from_utf8(c.finish_for_tests()).unwrap();
    assert_eq!(
        bytes(Command::new("GETSCRIPT").string(br#"a "b" \c"#)),
        "GETSCRIPT \"a \\\"b\\\" \\\\c\"\r\n"
    );
    assert_eq!(
        bytes(Command::new("GETSCRIPT").string(b"two\r\nlines")),
        "GETSCRIPT {10+}\r\ntwo\r\nlines\r\n"
    );
    assert_eq!(
        bytes(Command::new("PUTSCRIPT").string(b"x").literal(b"keep;")),
        "PUTSCRIPT \"x\" {5+}\r\nkeep;\r\n"
    );
    assert_eq!(
        bytes(Command::new("HAVESPACE").string(b"x").number(42)),
        "HAVESPACE \"x\" 42\r\n"
    );
    let long = vec![b'a'; 1025];
    assert!(bytes(Command::new("X").string(&long)).starts_with("X {1025+}\r\n"));
    // Debug never shows arguments.
    let debug = format!("{:?}", Command::new("AUTHENTICATE").string(b"c2VjcmV0"));
    assert!(!debug.contains("c2VjcmV0"), "{debug}");
}

#[test]
fn server_messages_are_plain_and_short() {
    assert_eq!(
        server_message(b"line 9: error\r\nline 10:\x07 bad\x1b[31m"),
        "line 9: error\nline 10:  bad [31m"
    );
    let long = server_message("é".repeat(700).as_bytes());
    assert_eq!(long.chars().count(), MAX_SERVER_MESSAGE_CHARS + 1);
}

// ------------------------------------------------------ hostile servers (in memory)

/// A server that sends `GREETING`, answers the sign-in with `OK`, then gives
/// each later command (its line, and the literal `{n+}` ending it) the next
/// of `replies` (raw bytes). The client end comes back signed in.
async fn scripted(replies: Vec<Vec<u8>>) -> ManageSieveSession {
    let (client, server) = tokio::io::duplex(64 * 1024);
    tokio::spawn(serve_script(server, replies));
    let mut session = ManageSieveSession::over(client, Duration::from_secs(5))
        .await
        .unwrap();
    session
        .authenticate_plain("ada", &Secret::from(PASSWORD))
        .await
        .unwrap();
    session
}

async fn serve_script(server: DuplexStream, replies: Vec<Vec<u8>>) {
    let mut io = BufReader::new(server);
    if io.get_mut().write_all(GREETING.as_bytes()).await.is_err() {
        return;
    }
    let mut line = Vec::new();
    let _ = io.read_until(b'\n', &mut line).await;
    let _ = io.get_mut().write_all(b"OK\r\n").await;
    for reply in replies {
        if !read_client_command(&mut io).await {
            return;
        }
        if io.get_mut().write_all(&reply).await.is_err() {
            return;
        }
    }
    // Keep the stream open, answering nothing, until the client goes away.
    while read_client_command(&mut io).await {}
}

/// Reads one client command: a line, plus the literal `{n+}` that may end
/// it and the line after the literal. `false` at the end of the stream.
async fn read_client_command(io: &mut BufReader<DuplexStream>) -> bool {
    let mut line = Vec::new();
    loop {
        line.clear();
        if io.read_until(b'\n', &mut line).await.unwrap_or(0) == 0 {
            return false;
        }
        let text = String::from_utf8_lossy(&line);
        let Some(len) = text
            .trim_end()
            .strip_suffix("+}")
            .and_then(|t| t.rsplit_once('{'))
            .and_then(|(_, n)| n.parse::<usize>().ok())
        else {
            return true;
        };
        let mut literal = vec![0; len];
        if tokio::io::AsyncReadExt::read_exact(io, &mut literal)
            .await
            .is_err()
        {
            return false;
        }
    }
}

#[tokio::test]
async fn an_oversized_literal_is_refused_before_it_is_read() {
    let mut session = scripted(vec![b"{2000000}\r\n".to_vec()]).await;
    let err = session.get_script("big").await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    // The stream position is unknown now: every later command fails at once.
    let err = session.list_scripts().await.unwrap_err();
    assert!(matches!(err, Error::Io { .. }), "{err:?}");
}

#[tokio::test]
async fn an_oversized_message_literal_is_refused() {
    let reply = format!("NO {{{}}}\r\n", wire::MAX_TEXT_LITERAL + 1).into_bytes();
    let mut session = scripted(vec![reply]).await;
    let err = session.put_script("x", b"keep;").await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
}

#[tokio::test(start_paused = true)]
async fn truncated_replies_fail_cleanly() {
    // Closed in the middle of a literal.
    let mut session = scripted(vec![b"{100}\r\nonly part".to_vec()]).await;
    drop_server_after_reply(&mut session).await;
    // Closed in the middle of a line.
    let mut session = scripted(vec![b"\"wemailit\" ACT".to_vec()]).await;
    let err = session.list_scripts().await.unwrap_err();
    assert!(
        matches!(err, Error::Timeout(_) | Error::Io { .. }),
        "{err:?}"
    );
}

async fn drop_server_after_reply(session: &mut ManageSieveSession) {
    let err = session.get_script("x").await.unwrap_err();
    assert!(
        matches!(err, Error::Timeout(_) | Error::Io { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_closed_connection_mid_reply_is_an_io_error() {
    let (client, server) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        let mut io = BufReader::new(server);
        io.get_mut().write_all(GREETING.as_bytes()).await.unwrap();
        let mut line = Vec::new();
        io.read_until(b'\n', &mut line).await.unwrap();
        io.get_mut().write_all(b"OK\r\n").await.unwrap();
        line.clear();
        io.read_until(b'\n', &mut line).await.unwrap();
        io.get_mut().write_all(b"{50}\r\nshort").await.unwrap();
        // Dropping `io` closes the stream.
    });
    let mut session = ManageSieveSession::over(client, Duration::from_secs(5))
        .await
        .unwrap();
    session
        .authenticate_plain("ada", &Secret::from(PASSWORD))
        .await
        .unwrap();
    let err = session.get_script("x").await.unwrap_err();
    assert!(
        matches!(&err, Error::Io { message, .. } if message.contains("closed")),
        "{err:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_times_out() {
    let mut session = scripted(Vec::new()).await;
    let started = tokio::time::Instant::now();
    let err = session.list_scripts().await.unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err:?}");
    assert!(started.elapsed() <= Duration::from_secs(6));
}

/// A server that sends one byte every few seconds never trips the read
/// timeout, but the command deadline still ends the command.
#[tokio::test(start_paused = true)]
async fn a_trickling_server_hits_the_command_deadline() {
    let (client, server) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        let mut io = BufReader::new(server);
        io.get_mut().write_all(GREETING.as_bytes()).await.unwrap();
        let mut line = Vec::new();
        io.read_until(b'\n', &mut line).await.unwrap();
        io.get_mut().write_all(b"OK\r\n").await.unwrap();
        line.clear();
        io.read_until(b'\n', &mut line).await.unwrap();
        io.get_mut().write_all(b"{100000}\r\n").await.unwrap();
        loop {
            tokio::time::sleep(Duration::from_secs(4)).await;
            if io.get_mut().write_all(b"x").await.is_err() {
                return;
            }
        }
    });
    let mut session = ManageSieveSession::over(client, Duration::from_secs(5))
        .await
        .unwrap();
    session
        .authenticate_plain("ada", &Secret::from(PASSWORD))
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    let err = session.get_script("x").await.unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err:?}");
    // Command deadline is three read timeouts here (15 s), plus a little.
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn overlong_lines_and_bare_line_feeds_are_refused() {
    let mut long = vec![b'"'];
    long.extend(std::iter::repeat_n(b'x', wire::MAX_LINE + 10));
    long.extend_from_slice(b"\"\r\n");
    let mut session = scripted(vec![long]).await;
    let err = session.list_scripts().await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");

    let mut session = scripted(vec![b"\"a\"\nOK\n".to_vec()]).await;
    let err = session.list_scripts().await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
}

#[tokio::test]
async fn too_many_reply_lines_are_refused() {
    let mut reply = "\"s\"\r\n".repeat(wire::MAX_REPLY_LINES + 1);
    reply.push_str("OK\r\n");
    let mut session = scripted(vec![reply.into_bytes()]).await;
    let err = session.list_scripts().await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
}

#[tokio::test]
async fn malformed_lists_are_refused() {
    for reply in [
        "\"a\" ACTIVE\r\n\"b\" ACTIVE\r\nOK\r\n",
        "\"a\" SLEEPING\r\nOK\r\n",
        "a\r\nOK\r\n",
    ] {
        let mut session = scripted(vec![reply.as_bytes().to_vec()]).await;
        let err = session.list_scripts().await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)), "{reply:?}: {err:?}");
    }
}

#[tokio::test]
async fn literals_in_list_and_messages_are_read() {
    let mut session = scripted(vec![
        b"{9}\r\nmy \"list\" ACTIVE\r\n\"other\"\r\nOK\r\n".to_vec(),
        b"NO {24}\r\nline 1: error\r\nline 2: x\r\n".to_vec(),
        b"BYE (TRYLATER) \"shutting down\"\r\n".to_vec(),
    ])
    .await;
    assert_eq!(
        session.list_scripts().await.unwrap(),
        vec![
            ScriptInfo {
                name: "my \"list\"".into(),
                active: true
            },
            ScriptInfo {
                name: "other".into(),
                active: false
            }
        ]
    );
    assert_eq!(
        session.check_script(b"BROKEN").await.unwrap(),
        ScriptVerdict::Rejected {
            code: None,
            message: "line 1: error\nline 2: x".into()
        }
    );
    let err = session.list_scripts().await.unwrap_err();
    assert!(
        matches!(&err, Error::Io { message, .. } if message.contains("BYE")),
        "{err:?}"
    );
    assert!(session.list_scripts().await.is_err());
}

#[tokio::test]
async fn a_greeting_that_is_not_managesieve_is_refused() {
    for greeting in [
        "* OK IMAP4rev1 ready\r\n",
        "OK \"no capabilities\"\r\n",
        "\"SIEVE\" \"x\"\r\nNO \"go away\"\r\n",
        "220 smtp.example ESMTP\r\nOK\r\n",
    ] {
        let (client, mut server) = tokio::io::duplex(1024);
        server.write_all(greeting.as_bytes()).await.unwrap();
        let err = ManageSieveSession::over(client, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Protocol(_)), "{greeting:?}: {err:?}");
    }
}

#[tokio::test]
async fn sign_in_refusals_never_carry_the_password() {
    let cases = [
        ("NO \"Authentication failed.\"\r\n", "failed"),
        ("NO (TRYLATER) \"Try again later.\"\r\n", "unavailable"),
        ("NO (AUTH-TOO-WEAK)\r\n", "unavailable"),
        ("\"Y2hhbGxlbmdl\"\r\nOK\r\n", "protocol"),
    ];
    for (reply, kind) in cases {
        let (client, server) = tokio::io::duplex(4096);
        let reply = reply.to_owned();
        tokio::spawn(async move {
            let mut io = BufReader::new(server);
            io.get_mut().write_all(GREETING.as_bytes()).await.unwrap();
            let mut line = Vec::new();
            io.read_until(b'\n', &mut line).await.unwrap();
            assert!(line.starts_with(b"AUTHENTICATE \"PLAIN\" \""), "{line:?}");
            io.get_mut().write_all(reply.as_bytes()).await.unwrap();
            io.read_until(b'\n', &mut line).await.ok();
        });
        let mut session = ManageSieveSession::over(client, Duration::from_secs(5))
            .await
            .unwrap();
        let err = session
            .authenticate_plain("ada", &Secret::from(PASSWORD))
            .await
            .unwrap_err();
        match kind {
            "failed" => assert!(matches!(err, Error::AuthenticationFailed(_)), "{err:?}"),
            "unavailable" => assert!(matches!(err, Error::AuthUnavailable(_)), "{err:?}"),
            _ => assert!(matches!(err, Error::Protocol(_)), "{err:?}"),
        }
        for text in [format!("{err}"), format!("{err:?}"), format!("{session:?}")] {
            assert!(!text.contains("battery"), "{text}");
        }
        // Not signed in: commands are refused locally.
        assert!(matches!(
            session.list_scripts().await,
            Err(Error::Internal(_))
        ));
    }
}

#[tokio::test]
async fn no_plain_mechanism_means_no_password_is_sent() {
    let (client, mut server) = tokio::io::duplex(4096);
    server
        .write_all(b"\"SASL\" \"GSSAPI\"\r\n\"SIEVE\" \"fileinto\"\r\nOK\r\n")
        .await
        .unwrap();
    let mut session = ManageSieveSession::over(client, Duration::from_secs(5))
        .await
        .unwrap();
    let err = session
        .authenticate_plain("ada", &Secret::from(PASSWORD))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthUnavailable(_)), "{err:?}");
    drop(session);
    let mut rest = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut server, &mut rest)
        .await
        .unwrap();
    assert!(rest.is_empty(), "the client sent {rest:?}");
}

#[tokio::test]
async fn invalid_names_and_sizes_are_refused_locally() {
    let mut session = scripted(Vec::new()).await;
    for name in ["", "a\r\nLOGOUT", "tab\there", "nul\0", "line\u{2028}sep"] {
        let err = session.get_script(name).await.unwrap_err();
        assert!(
            matches!(err, Error::InvalidConfig { .. }),
            "{name:?}: {err:?}"
        );
    }
    let long = "n".repeat(MAX_SCRIPT_NAME_BYTES + 1);
    assert!(session.put_script(&long, b"keep;").await.is_err());
    let big = vec![b'#'; MAX_SCRIPT_BYTES + 1];
    assert!(matches!(
        session.put_script("x", &big).await,
        Err(Error::TooMany(_))
    ));
}

// ------------------------------------------------------------- fake server, TLS

fn tls_source(cert: &TestCert) -> TlsSource {
    TlsSource::Fixed(config_with_roots(vec![cert.cert.clone()]).unwrap())
}

fn connector(cert: &TestCert) -> ManageSieveConnector {
    ManageSieveConnector::for_tests(tls_source(cert), Duration::from_secs(5))
}

async fn signed_in(
    server: &FakeSieve,
    cert: &TestCert,
    security: TransportSecurity,
) -> ManageSieveSession {
    let endpoint = ServerEndpoint::new("127.0.0.1", server.port, security);
    let mut session = connector(cert).connect(&endpoint).await.unwrap();
    session
        .authenticate_plain("ada@example.org", &Secret::from(PASSWORD))
        .await
        .unwrap();
    session
}

#[tokio::test]
async fn starttls_reads_the_capabilities_again_over_tls() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        ..FakeSieveConfig::default()
    })
    .await;
    let endpoint = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::StartTls);
    let mut session = connector(&cert).connect(&endpoint).await.unwrap();
    let caps = session.capabilities().clone();
    // Before TLS the fake offers no PLAIN and STARTTLS; after it, the reverse.
    assert_eq!(caps.sasl, vec!["PLAIN", "LOGIN"]);
    assert!(!caps.starttls);
    assert_eq!(caps.implementation.as_deref(), Some("Fake Pigeonhole"));
    assert_eq!(caps.version.as_deref(), Some("1.0"));
    assert_eq!(caps.max_redirects, Some(4));
    assert!(caps.has_extension("IMAP4FLAGS"));
    assert_eq!(
        caps.missing_extensions(&["fileinto", "copy", "mime"]),
        Vec::<&str>::new()
    );
    assert_eq!(caps.missing_extensions(&["regex2"]), vec!["regex2"]);
    session
        .authenticate_plain("ada@example.org", &Secret::from(PASSWORD))
        .await
        .unwrap();
    assert_eq!(session.list_scripts().await.unwrap(), Vec::new());
    session.logout().await;
    assert_eq!(
        server.with(|s| s.commands.clone()),
        vec!["STARTTLS", "AUTHENTICATE", "LISTSCRIPTS", "LOGOUT"]
    );
}

#[tokio::test]
async fn a_server_without_starttls_is_refused_before_the_password() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        offer_starttls: false,
        ..FakeSieveConfig::default()
    })
    .await;
    let endpoint = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::StartTls);
    let err = connector(&cert).connect(&endpoint).await.unwrap_err();
    assert!(
        matches!(&err, Error::Connect { server: "ManageSieve", source } if matches!(**source, Error::Insecure(_))),
        "{err:?}"
    );
    assert!(server.with(|s| s.commands.is_empty()));
}

#[tokio::test]
async fn data_injected_before_the_tls_handshake_is_refused() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        inject_after_starttls: true,
        ..FakeSieveConfig::default()
    })
    .await;
    let endpoint = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::StartTls);
    let err = connector(&cert).connect(&endpoint).await.unwrap_err();
    // The extra bytes usually arrive with the `OK` (refused as injected); if
    // they come separately they break the handshake instead. Either way no
    // session.
    assert!(
        matches!(&err, Error::Connect { source, .. } if matches!(**source, Error::Insecure(_) | Error::Tls(_))),
        "{err:?}"
    );
}

#[tokio::test]
async fn unencrypted_endpoints_are_refused_without_connecting() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig::default()).await;
    let endpoint = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
    let err = connector(&cert).connect(&endpoint).await.unwrap_err();
    assert!(
        matches!(&err, Error::Connect { source, .. } if matches!(**source, Error::Insecure(_))),
        "{err:?}"
    );
    assert!(server.with(|s| s.commands.is_empty()));
}

#[tokio::test]
async fn a_certificate_for_another_name_is_refused() {
    let cert = TestCert::new(&["sieve.example.org"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        ..FakeSieveConfig::default()
    })
    .await;
    let endpoint = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::Tls);
    let err = connector(&cert).connect(&endpoint).await.unwrap_err();
    assert!(
        matches!(&err, Error::Connect { source, .. } if matches!(**source, Error::Tls(_))),
        "{err:?}"
    );
}

#[tokio::test]
async fn the_server_policy_refuses_the_sieve_port_unless_allowed() {
    let connector = ManageSieveConnector::new(ConnectPolicy::server());
    let endpoint = ServerEndpoint::new("127.0.0.1", DEFAULT_PORT, TransportSecurity::StartTls);
    let err = connector.connect(&endpoint).await.unwrap_err();
    assert!(
        matches!(&err, Error::Connect { source, .. } if matches!(**source, Error::PolicyDenied(_))),
        "{err:?}"
    );
}

#[tokio::test]
async fn sign_in_is_refused_or_unavailable() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        ..FakeSieveConfig::default()
    })
    .await;
    let endpoint = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::Tls);
    let mut session = connector(&cert).connect(&endpoint).await.unwrap();
    let err = session
        .authenticate_plain("ada@example.org", &Secret::from("wrong"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthenticationFailed(_)), "{err:?}");

    server.with(|s| s.auth_reply = Some("NO (TRYLATER) \"Busy.\"".into()));
    let mut session = connector(&cert).connect(&endpoint).await.unwrap();
    let err = session
        .authenticate_plain("ada@example.org", &Secret::from(PASSWORD))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthUnavailable(_)), "{err:?}");
}

#[tokio::test]
async fn every_command_against_the_fake_over_tls() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        ..FakeSieveConfig::default()
    })
    .await;
    let mut session = signed_in(&server, &cert, TransportSecurity::Tls).await;

    assert_eq!(session.list_scripts().await.unwrap(), Vec::new());
    assert_eq!(session.get_script(WEMAILIT_SCRIPT).await.unwrap(), None);

    // CHECKSCRIPT: valid, valid with warnings, invalid (multi-line literal).
    assert_eq!(
        session.check_script(b"keep;\r\n").await.unwrap(),
        ScriptVerdict::Accepted { warnings: None }
    );
    assert_eq!(
        session.check_script(b"# WARN\r\nkeep;\r\n").await.unwrap(),
        ScriptVerdict::Accepted {
            warnings: Some("line 1: warning: be careful.".into())
        }
    );
    assert_eq!(
        session.check_script(b"BROKEN;\r\n").await.unwrap(),
        ScriptVerdict::Rejected {
            code: None,
            message: "line 3: error: unknown command 'BROKEN'.\nerror: validation failed.".into()
        }
    );

    // PUTSCRIPT with a name and a script that need quoting and a literal.
    let name = "Filters \"WeMailIt\" \\ Entwürfe";
    let script = "# Ünïcödé \"quotes\" \\ {5+}\r\nkeep;\r\n".as_bytes();
    assert_eq!(
        session.put_script(name, script).await.unwrap(),
        ScriptVerdict::Accepted { warnings: None }
    );
    assert_eq!(
        session.get_script(name).await.unwrap().as_deref(),
        Some(script)
    );
    assert!(matches!(
        session.put_script("bad", b"BROKEN").await.unwrap(),
        ScriptVerdict::Rejected { .. }
    ));
    assert_eq!(session.get_script("bad").await.unwrap(), None);

    // SETACTIVE and LISTSCRIPTS.
    session.set_active(Some(name)).await.unwrap();
    assert_eq!(
        session.list_scripts().await.unwrap(),
        vec![ScriptInfo {
            name: name.into(),
            active: true
        }]
    );
    let err = session.set_active(Some("missing")).await.unwrap_err();
    assert!(
        matches!(&err, Error::CommandFailed { command: "SETACTIVE", code: Some(c), .. } if c == "NONEXISTENT"),
        "{err:?}"
    );
    session.set_active(None).await.unwrap();
    assert!(!session.list_scripts().await.unwrap()[0].active);

    // HAVESPACE and the quota.
    assert_eq!(
        session.have_space(WEMAILIT_SCRIPT, 500).await.unwrap(),
        SpaceVerdict::Enough
    );
    assert_eq!(
        session.have_space(WEMAILIT_SCRIPT, 200_000).await.unwrap(),
        SpaceVerdict::NotEnough {
            code: Some("QUOTA/MAXSIZE".into()),
            message: "Script is too large.".into()
        }
    );
    server.with(|s| s.quota = 10);
    assert_eq!(
        session.put_script("x", b"keep; keep; keep;").await.unwrap(),
        ScriptVerdict::Rejected {
            code: Some("QUOTA/MAXSIZE".into()),
            message: "Script is too large.".into()
        }
    );

    session.logout().await;
}

#[tokio::test]
async fn checkscript_needs_an_rfc_5804_server() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        version: false,
        ..FakeSieveConfig::default()
    })
    .await;
    let mut session = signed_in(&server, &cert, TransportSecurity::Tls).await;
    assert!(!session.capabilities().can_check_scripts());
    assert!(matches!(
        session.check_script(b"keep;").await,
        Err(Error::Unsupported(_))
    ));
}

/// The Filters page's save path in short: write the rules, store them, read
/// them back as WeMailIt's own, and keep a script made elsewhere untouched.
#[tokio::test]
async fn rules_survive_a_round_trip_through_the_server() {
    use crate::sieve::{
        read_script, write_script, Action, Condition, MatchKind, Rule, ScriptReading, TextOp,
    };
    let cert = TestCert::new(&["127.0.0.1"]);
    let server = FakeSieve::start(FakeSieveConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        ..FakeSieveConfig::default()
    })
    .await;
    let mut session = signed_in(&server, &cert, TransportSecurity::StartTls).await;
    let rules = vec![Rule {
        id: "r1".into(),
        name: "Invoices \"2024\"".into(),
        enabled: true,
        match_kind: MatchKind::All,
        conditions: vec![Condition::From {
            op: TextOp::Contains,
            value: "billing@example.com".into(),
        }],
        actions: vec![
            Action::MoveTo {
                folder: "Rechnungen/Büro".into(),
            },
            Action::MarkRead,
        ],
        stop: false,
    }];
    let script = write_script(&rules).unwrap();
    assert_eq!(
        session.check_script(script.as_bytes()).await.unwrap(),
        ScriptVerdict::Accepted { warnings: None }
    );
    assert!(matches!(
        session
            .put_script(WEMAILIT_SCRIPT, script.as_bytes())
            .await
            .unwrap(),
        ScriptVerdict::Accepted { .. }
    ));
    session.set_active(Some(WEMAILIT_SCRIPT)).await.unwrap();
    let stored = session.get_script(WEMAILIT_SCRIPT).await.unwrap().unwrap();
    assert_eq!(read_script(&stored), ScriptReading::Ours(rules));

    let sogo = format!(
        "require \"fileinto\";\r\nif header :contains \"subject\" {} {{ fileinto \"X\"; }}\r\n",
        q("[Harbor]")
    );
    session.put_script("sogo", sogo.as_bytes()).await.unwrap();
    let stored = session.get_script("sogo").await.unwrap().unwrap();
    assert!(matches!(
        read_script(&stored),
        ScriptReading::MadeElsewhere { script, .. } if script == sogo.as_bytes()
    ));
}

// ------------------------------------------------------------ review fix pass

/// A command whose future is dropped half way (a caller's timeout) leaves the
/// rest of its reply on the wire: the next command must fail, not read it.
#[tokio::test(start_paused = true)]
async fn a_cancelled_command_leaves_the_session_unusable() {
    let mut session = scripted(vec![b"{100}\r\nonly part of it".to_vec()]).await;
    let cancelled = tokio::time::timeout(Duration::from_secs(1), session.get_script("x")).await;
    assert!(cancelled.is_err(), "the command should still be waiting");
    let err = session.list_scripts().await.unwrap_err();
    assert!(
        matches!(&err, Error::Io { message, .. } if message.contains("unusable")),
        "{err:?}"
    );
}

/// Data the server sends before a command is written is out of step.
#[tokio::test]
async fn unrequested_data_before_a_command_breaks_the_session() {
    let mut session = scripted(vec![b"OK\r\nOK \"extra\"\r\n".to_vec()]).await;
    session.set_active(None).await.unwrap();
    let err = session.list_scripts().await.unwrap_err();
    assert!(
        matches!(&err, Error::Io { message, .. } if message.contains("not asked for")),
        "{err:?}"
    );
    assert!(session.list_scripts().await.is_err());
}

/// Only a `NO` without a code (errors in the script) or with a quota code is
/// a verdict on the script; other codes are about the request.
#[tokio::test]
async fn script_refusals_with_other_codes_are_command_failures() {
    let mut session = scripted(vec![
        b"NO (TRYLATER) \"busy\"\r\n".to_vec(),
        b"NO (NONEXISTENT) \"gone\"\r\n".to_vec(),
        b"NO (ACTIVE) \"in use\"\r\n".to_vec(),
        b"NO (ENCRYPT-NEEDED)\r\n".to_vec(),
        b"NO (TRYLATER) \"busy\"\r\n".to_vec(),
        b"NO (QUOTA/MAXSCRIPTS) \"too many\"\r\n".to_vec(),
        b"NO \"line 1: error\"\r\n".to_vec(),
    ])
    .await;
    for code in ["TRYLATER", "NONEXISTENT", "ACTIVE", "ENCRYPT-NEEDED"] {
        let err = session.put_script("x", b"keep;").await.unwrap_err();
        assert!(
            matches!(&err, Error::CommandFailed { command: "PUTSCRIPT", code: Some(c), .. } if c == code),
            "{code}: {err:?}"
        );
    }
    let err = session.check_script(b"keep;").await.unwrap_err();
    assert!(
        matches!(
            &err,
            Error::CommandFailed {
                command: "CHECKSCRIPT",
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        session.put_script("x", b"keep;").await.unwrap(),
        ScriptVerdict::Rejected {
            code: Some("QUOTA/MAXSCRIPTS".into()),
            message: "too many".into()
        }
    );
    assert_eq!(
        session.put_script("x", b"keep;").await.unwrap(),
        ScriptVerdict::Rejected {
            code: None,
            message: "line 1: error".into()
        }
    );
}

#[tokio::test]
async fn warnings_sent_as_a_literal_are_read() {
    let text = "line 4: warning: a\r\nline 5: b";
    let reply = format!("OK (WARNINGS) {{{}}}\r\n{text}\r\n", text.len());
    let mut session = scripted(vec![reply.into_bytes()]).await;
    assert_eq!(
        session.put_script("x", b"keep;\r\n").await.unwrap(),
        ScriptVerdict::Accepted {
            warnings: Some("line 4: warning: a\nline 5: b".into())
        }
    );
}

#[tokio::test]
async fn a_capability_list_with_literals_is_read() {
    let (client, mut server) = tokio::io::duplex(4096);
    server
        .write_all(
            b"{14}\r\nIMPLEMENTATION {18}\r\nDovecot Pigeonhole\r\n\
              \"SASL\" {5}\r\nPLAIN\r\n\
              \"SIEVE\" {17}\r\nfileinto\r\nmime  x\r\n\
              OK {5}\r\nready\r\n",
        )
        .await
        .unwrap();
    let session = ManageSieveSession::over(client, Duration::from_secs(5))
        .await
        .unwrap();
    let caps = session.capabilities();
    assert_eq!(caps.implementation.as_deref(), Some("Dovecot Pigeonhole"));
    assert_eq!(caps.sasl, vec!["PLAIN"]);
    assert_eq!(caps.sieve_extensions, vec!["fileinto", "mime", "x"]);
}

/// PLAIN with an initial response needs no challenge: one is cancelled with
/// `"*"` at once, and the sign-in fails without waiting for a deadline.
#[tokio::test(start_paused = true)]
async fn a_challenge_during_plain_is_cancelled_at_once() {
    let (client, server) = tokio::io::duplex(4096);
    let server_task = tokio::spawn(async move {
        let mut io = BufReader::new(server);
        io.get_mut().write_all(GREETING.as_bytes()).await.unwrap();
        let mut line = Vec::new();
        io.read_until(b'\n', &mut line).await.unwrap();
        io.get_mut()
            .write_all(b"\"Y2hhbGxlbmdl\"\r\n")
            .await
            .unwrap();
        line.clear();
        io.read_until(b'\n', &mut line).await.unwrap();
        io.get_mut()
            .write_all(b"NO \"Authentication cancelled.\"\r\n")
            .await
            .unwrap();
        line
    });
    let mut session = ManageSieveSession::over(client, Duration::from_secs(5))
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    let err = session
        .authenticate_plain("ada", &Secret::from(PASSWORD))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(server_task.await.unwrap(), b"\"*\"\r\n");
}

#[tokio::test]
async fn nul_in_the_user_name_or_password_is_refused_before_sending() {
    for (user, password) in [("ada\0admin", PASSWORD), ("ada", "pass\0word")] {
        let (client, mut server) = tokio::io::duplex(4096);
        server.write_all(GREETING.as_bytes()).await.unwrap();
        let mut session = ManageSieveSession::over(client, Duration::from_secs(5))
            .await
            .unwrap();
        let err = session
            .authenticate_plain(user, &Secret::from(password))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidConfig { .. }), "{err:?}");
        assert!(!format!("{err}").contains("word\0"), "{err}");
        drop(session);
        let mut rest = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut server, &mut rest)
            .await
            .unwrap();
        assert!(rest.is_empty(), "the client sent {rest:?}");
    }
}
