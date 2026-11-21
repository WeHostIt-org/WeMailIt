//! An in-process fake SMTP submission server for tests (compiled for `cargo test`
//! and for the `test-support` feature, see [`crate::testing`]).
//!
//! It implements `EHLO`, `STARTTLS`, `AUTH PLAIN` (with or without initial
//! response), `AUTH LOGIN`, `MAIL FROM` (with `SIZE` checking), `RCPT TO` with
//! configurable rejections, `DATA` with dot-unstuffing, `RSET`, `NOOP` and `QUIT`.
//! Like Postfix on Mailcow, it offers `AUTH` only over TLS when STARTTLS is
//! configured. Misbehaviours (refusing STARTTLS, injecting data after it, dropping
//! the connection after the message) are switchable.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use crate::imap::fake::FakeTls;
use crate::tls::Io;

/// Feature switches.
#[derive(Clone)]
pub(crate) struct FakeSmtpConfig {
    pub tls: FakeTls,
    /// Offered SASL mechanisms, e.g. `["PLAIN", "LOGIN"]`.
    pub auth: Vec<&'static str>,
    pub user: String,
    pub password: String,
    /// More accepted `(user, password)` pairs besides `user`/`password`.
    pub users: Vec<(String, String)>,
    /// `SIZE` limit to announce.
    pub size: Option<u64>,
    pub smtputf8: bool,
    /// Whether `STARTTLS` is announced (when `tls` is `StartTls`).
    pub advertise_starttls: bool,
    /// Reply to `STARTTLS` instead of `220 Ready`.
    pub starttls_reply: Option<String>,
    /// Bytes sent right after the `220 Ready` reply, before the handshake.
    pub inject_after_starttls: Option<String>,
    /// `(address, reply)`: `RCPT TO` replies for specific recipients.
    pub reject: Vec<(String, String)>,
    /// Reply after the message data instead of `250`.
    pub data_reply: Option<String>,
    /// Close the connection after the message data instead of replying.
    pub drop_after_data: bool,
    /// Stall the reply to the message data (after recording the message) until
    /// released.
    pub hold_after_data: Option<crate::imap::fake::Hold>,
    /// Reply to an `AUTH` with credentials instead of checking them.
    pub auth_reply: Option<String>,
}

impl Default for FakeSmtpConfig {
    fn default() -> Self {
        Self {
            tls: FakeTls::None,
            auth: vec!["PLAIN", "LOGIN"],
            user: "ada@example.org".into(),
            password: "correct \"horse\" battery\\staple".into(),
            users: Vec::new(),
            size: Some(10 * 1024 * 1024),
            smtputf8: true,
            advertise_starttls: true,
            starttls_reply: None,
            inject_after_starttls: None,
            reject: Vec::new(),
            data_reply: None,
            drop_after_data: false,
            hold_after_data: None,
            auth_reply: None,
        }
    }
}

/// A message the server accepted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Received {
    pub from: String,
    /// `MAIL FROM` parameters, e.g. `SIZE=123 SMTPUTF8`.
    pub params: String,
    pub recipients: Vec<String>,
    /// The data as sent on the wire (dot-stuffed, without the final `.` line).
    pub wire: Vec<u8>,
    /// The data after dot-unstuffing.
    pub data: Vec<u8>,
    pub over_tls: bool,
}

/// Shared server state.
#[derive(Debug, Default)]
pub(crate) struct FakeSmtpState {
    /// Command lines received; `AUTH` exchanges are recorded as `AUTH <mechanism>`
    /// only, without credentials.
    pub commands: Vec<String>,
    pub messages: Vec<Received>,
    pub logins: u32,
    /// TCP connections accepted.
    pub connections: u32,
}

/// A running fake server.
pub(crate) struct FakeSmtpServer {
    pub port: u16,
    pub state: Arc<Mutex<FakeSmtpState>>,
}

impl FakeSmtpServer {
    pub async fn start(config: FakeSmtpConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(FakeSmtpState::default()));
        let shared = state.clone();
        let config = Arc::new(config);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = shared.clone();
                state.lock().unwrap().connections += 1;
                let config = config.clone();
                tokio::spawn(async move {
                    let _ = serve(stream, &config, &state).await;
                });
            }
        });
        Self { port, state }
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut FakeSmtpState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    pub fn commands(&self) -> Vec<String> {
        self.with(|s| s.commands.clone())
    }

    pub fn messages(&self) -> Vec<Received> {
        self.with(|s| s.messages.clone())
    }
}

#[derive(Default)]
struct Conn {
    tls_active: bool,
    authenticated: bool,
    from: Option<(String, String)>,
    recipients: Vec<String>,
}

enum End {
    Closed,
    StartTls,
}

async fn serve(
    stream: TcpStream,
    config: &FakeSmtpConfig,
    state: &Mutex<FakeSmtpState>,
) -> std::io::Result<()> {
    let mut conn = Conn::default();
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
                conn = Conn {
                    tls_active: true,
                    ..Conn::default()
                };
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
    send(io, "220 fake.smtp ESMTP ready\r\n").await
}

async fn send<S: Io>(io: &mut BufReader<S>, text: &str) -> std::io::Result<()> {
    io.get_mut().write_all(text.as_bytes()).await?;
    io.get_mut().flush().await
}

async fn read_line<S: Io>(io: &mut BufReader<S>) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    if io.read_until(b'\n', &mut line).await? == 0 {
        return Ok(None);
    }
    if line.ends_with(b"\n") {
        line.pop();
    }
    if line.ends_with(b"\r") {
        line.pop();
    }
    Ok(Some(line))
}

fn ehlo_reply(config: &FakeSmtpConfig, conn: &Conn) -> String {
    let starttls_mode = matches!(config.tls, FakeTls::StartTls(_));
    let mut lines = vec!["fake.smtp greets you".to_owned(), "PIPELINING".to_owned()];
    if let Some(size) = config.size {
        lines.push(format!("SIZE {size}"));
    }
    if starttls_mode && !conn.tls_active && config.advertise_starttls {
        lines.push("STARTTLS".into());
    }
    // Like Postfix with smtpd_tls_auth_only: AUTH only once the connection is secure.
    if !config.auth.is_empty() && (!starttls_mode || conn.tls_active) {
        lines.push(format!("AUTH {}", config.auth.join(" ")));
    }
    lines.push("ENHANCEDSTATUSCODES".into());
    lines.push("8BITMIME".into());
    if config.smtputf8 {
        lines.push("SMTPUTF8".into());
    }
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        let sep = if i + 1 == lines.len() { ' ' } else { '-' };
        let _ = write!(out, "250{sep}{l}\r\n");
    }
    out
}

fn angle_address(arg: &str) -> Option<(String, String)> {
    let open = arg.find('<')?;
    let close = arg[open..].find('>')? + open;
    Some((
        arg[open + 1..close].to_owned(),
        arg[close + 1..].trim().to_owned(),
    ))
}

fn decode(line: &[u8]) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(line)
        .unwrap_or_default()
}

#[allow(clippy::too_many_lines)]
async fn session<S: Io>(
    io: &mut BufReader<S>,
    config: &FakeSmtpConfig,
    state: &Mutex<FakeSmtpState>,
    conn: &mut Conn,
) -> std::io::Result<End> {
    loop {
        let Some(line) = read_line(io).await? else {
            return Ok(End::Closed);
        };
        let text = String::from_utf8_lossy(&line).to_string();
        let (verb, arg) = text.split_once(' ').unwrap_or((text.as_str(), ""));
        let verb = verb.to_ascii_uppercase();
        let logged = if verb == "AUTH" {
            format!(
                "AUTH {}",
                arg.split(' ').next().unwrap_or("").to_ascii_uppercase()
            )
        } else {
            text.clone()
        };
        state.lock().unwrap().commands.push(logged);

        let reply: String = match verb.as_str() {
            "EHLO" => ehlo_reply(config, conn),
            "HELO" | "NOOP" => "250 2.0.0 Ok\r\n".into(),
            "QUIT" => {
                send(io, "221 2.0.0 Bye\r\n").await?;
                return Ok(End::Closed);
            }
            "RSET" => {
                conn.from = None;
                conn.recipients.clear();
                "250 2.0.0 Ok\r\n".into()
            }
            "STARTTLS" => {
                if !matches!(config.tls, FakeTls::StartTls(_)) || conn.tls_active {
                    "502 5.5.1 STARTTLS not available\r\n".into()
                } else if let Some(reply) = &config.starttls_reply {
                    format!("{reply}\r\n")
                } else {
                    let mut reply = "220 2.0.0 Ready to start TLS\r\n".to_owned();
                    if let Some(extra) = &config.inject_after_starttls {
                        reply.push_str(extra);
                    }
                    send(io, &reply).await?;
                    return Ok(End::StartTls);
                }
            }
            "AUTH" => {
                let mut words = arg.split(' ');
                let mechanism = words.next().unwrap_or("").to_ascii_uppercase();
                let offered = config.auth.iter().any(|m| *m == mechanism)
                    && (!matches!(config.tls, FakeTls::StartTls(_)) || conn.tls_active);
                let credentials = match mechanism.as_str() {
                    _ if !offered => None,
                    "PLAIN" => {
                        let payload = if let Some(ir) = words.next() {
                            decode(ir.as_bytes())
                        } else {
                            send(io, "334 \r\n").await?;
                            decode(&read_line(io).await?.unwrap_or_default())
                        };
                        let mut parts = payload.split(|&b| b == 0).skip(1);
                        Some((
                            parts.next().unwrap_or_default().to_vec(),
                            parts.next().unwrap_or_default().to_vec(),
                        ))
                    }
                    "LOGIN" => {
                        send(io, "334 VXNlcm5hbWU6\r\n").await?;
                        let user = decode(&read_line(io).await?.unwrap_or_default());
                        send(io, "334 UGFzc3dvcmQ6\r\n").await?;
                        let pass = decode(&read_line(io).await?.unwrap_or_default());
                        Some((user, pass))
                    }
                    _ => None,
                };
                match credentials {
                    None => "504 5.5.4 Unrecognized authentication type\r\n".into(),
                    Some(_) if config.auth_reply.is_some() => {
                        format!("{}\r\n", config.auth_reply.as_deref().unwrap_or_default())
                    }
                    Some((u, p))
                        if (u == config.user.as_bytes() && p == config.password.as_bytes())
                            || config
                                .users
                                .iter()
                                .any(|(cu, cp)| u == cu.as_bytes() && p == cp.as_bytes()) =>
                    {
                        conn.authenticated = true;
                        state.lock().unwrap().logins += 1;
                        "235 2.7.0 Authentication successful\r\n".into()
                    }
                    Some(_) => "535 5.7.8 Error: authentication failed\r\n".into(),
                }
            }
            "MAIL" if !config.auth.is_empty() && !conn.authenticated => {
                "530 5.7.0 Authentication required\r\n".into()
            }
            "MAIL" => match angle_address(arg) {
                Some((from, params)) => {
                    let size: Option<u64> = params
                        .split(' ')
                        .find_map(|p| p.strip_prefix("SIZE="))
                        .and_then(|n| n.parse().ok());
                    if let (Some(limit), Some(size)) = (config.size, size) {
                        if size > limit {
                            send(io, "552 5.3.4 Message size exceeds limit\r\n").await?;
                            continue;
                        }
                    }
                    conn.from = Some((from, params));
                    conn.recipients.clear();
                    "250 2.1.0 Ok\r\n".into()
                }
                None => "501 5.5.4 Syntax error\r\n".into(),
            },
            "RCPT" if conn.from.is_none() => "503 5.5.1 Need MAIL command\r\n".into(),
            "RCPT" => match angle_address(arg) {
                Some((to, _)) => {
                    if let Some((_, reply)) = config.reject.iter().find(|(a, _)| *a == to) {
                        format!("{reply}\r\n")
                    } else {
                        conn.recipients.push(to);
                        "250 2.1.5 Ok\r\n".into()
                    }
                }
                None => "501 5.5.4 Syntax error\r\n".into(),
            },
            "DATA" if conn.recipients.is_empty() => "554 5.5.1 No valid recipients\r\n".into(),
            "DATA" => {
                send(io, "354 End data with <CR><LF>.<CR><LF>\r\n").await?;
                let mut wire = Vec::new();
                let mut data = Vec::new();
                loop {
                    let mut l = Vec::new();
                    if io.read_until(b'\n', &mut l).await? == 0 {
                        return Ok(End::Closed);
                    }
                    if l == b".\r\n" {
                        break;
                    }
                    wire.extend_from_slice(&l);
                    data.extend_from_slice(l.strip_prefix(b".").unwrap_or(&l));
                }
                if config.drop_after_data {
                    return Ok(End::Closed);
                }
                let (from, params) = conn.from.take().unwrap_or_default();
                state.lock().unwrap().messages.push(Received {
                    from,
                    params,
                    recipients: std::mem::take(&mut conn.recipients),
                    wire,
                    data,
                    over_tls: conn.tls_active,
                });
                if let Some(hold) = &config.hold_after_data {
                    hold.reached.notify_one();
                    hold.release.notified().await;
                }
                match &config.data_reply {
                    Some(reply) => format!("{reply}\r\n"),
                    None => "250 2.0.0 Ok: queued as FAKE1\r\n".into(),
                }
            }
            _ => "502 5.5.2 Error: command not recognized\r\n".into(),
        };
        send(io, &reply).await?;
    }
}
