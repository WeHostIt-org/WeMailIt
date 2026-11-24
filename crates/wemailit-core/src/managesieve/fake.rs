//! An in-process fake ManageSieve server for tests (compiled only for
//! `cargo test`).
//!
//! It keeps scripts in memory and answers the commands the client uses:
//! `STARTTLS`, `AUTHENTICATE "PLAIN"`, `LISTSCRIPTS`, `GETSCRIPT`, `PUTSCRIPT`,
//! `CHECKSCRIPT`, `SETACTIVE`, `HAVESPACE` and `LOGOUT`. A script containing
//! `BROKEN` is refused with a multi-line message (as a literal), one
//! containing `WARN` is accepted with `OK (WARNINGS)`, one larger than the
//! quota is refused with `NO (QUOTA/MAXSIZE)`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::wire::{tokenize, Token};
use crate::imap::fake::FakeTls;
use crate::tls::Io;

/// Feature switches.
#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct FakeSieveConfig {
    pub tls: FakeTls,
    pub user: String,
    pub password: String,
    /// The `SASL` capability after TLS.
    pub sasl: String,
    /// The `SIEVE` capability.
    pub extensions: String,
    /// Announces `VERSION "1.0"` (and so `CHECKSCRIPT`).
    pub version: bool,
    /// With [`FakeTls::StartTls`]: whether `STARTTLS` is announced.
    pub offer_starttls: bool,
    /// Sends bytes right after `OK` to `STARTTLS`, before the handshake.
    pub inject_after_starttls: bool,
}

impl Default for FakeSieveConfig {
    fn default() -> Self {
        Self {
            tls: FakeTls::None,
            user: "ada@example.org".into(),
            password: "correct \"horse\" battery\\staple".into(),
            sasl: "PLAIN LOGIN".into(),
            extensions: "fileinto reject envelope encoded-character vacation subaddress \
                         comparator-i;ascii-numeric relational regex imap4flags copy include \
                         variables body enotify environment mailbox date index ihave \
                         duplicate mime foreverypart extracttext"
                .into(),
            version: true,
            offer_starttls: true,
            inject_after_starttls: false,
        }
    }
}

/// The fake's scripts and what it saw.
#[derive(Debug, Default)]
pub(crate) struct FakeSieveState {
    pub scripts: BTreeMap<String, Vec<u8>>,
    pub active: Option<String>,
    /// Command names in order.
    pub commands: Vec<String>,
    /// Replaces the answer to a correct `AUTHENTICATE` (raw, without CRLF).
    pub auth_reply: Option<String>,
    /// Largest script accepted.
    pub quota: usize,
    /// `PUTSCRIPT` of this name is refused (`NO`, no code).
    pub refuse_put: Option<String>,
    /// Waits this long before answering each command of this name.
    pub stall: Option<(String, std::time::Duration)>,
    /// Runs once, before the answer to a command (see [`Hook`]).
    pub hook: Option<Hook>,
}

/// A change made "elsewhere" while a client works: `run` is called once, on
/// the `nth` (from 0) command named `command`, before it is answered.
pub(crate) struct Hook {
    pub command: &'static str,
    pub nth: usize,
    pub run: Box<dyn FnOnce(&mut FakeSieveState) + Send>,
}

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hook")
            .field("command", &self.command)
            .field("nth", &self.nth)
            .finish_non_exhaustive()
    }
}

/// A running fake server.
pub(crate) struct FakeSieve {
    pub port: u16,
    pub state: Arc<Mutex<FakeSieveState>>,
}

impl FakeSieve {
    pub async fn start(config: FakeSieveConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(FakeSieveState {
            quota: 100_000,
            ..FakeSieveState::default()
        }));
        let shared = state.clone();
        let config = Arc::new(config);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = shared.clone();
                let config = config.clone();
                tokio::spawn(async move {
                    let _ = serve(stream, &config, &state).await;
                });
            }
        });
        Self { port, state }
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut FakeSieveState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }
}

/// A Sieve/ManageSieve quoted string.
pub(crate) fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn capabilities(config: &FakeSieveConfig, tls: bool) -> String {
    let mut out = String::new();
    out.push_str("\"IMPLEMENTATION\" \"Fake Pigeonhole\"\r\n");
    // Like Dovecot: no PLAIN before TLS.
    let sasl = if tls { config.sasl.as_str() } else { "" };
    let _ = write!(out, "\"SASL\" {}\r\n", q(sasl));
    let _ = write!(out, "\"SIEVE\" {}\r\n", q(&config.extensions));
    if !tls && config.offer_starttls {
        out.push_str("\"STARTTLS\"\r\n");
    }
    out.push_str("\"MAXREDIRECTS\" \"4\"\r\n");
    if config.version {
        out.push_str("\"VERSION\" \"1.0\"\r\n");
    }
    out.push_str("OK \"Fake ready.\"\r\n");
    out
}

async fn serve(
    stream: TcpStream,
    config: &FakeSieveConfig,
    state: &Mutex<FakeSieveState>,
) -> std::io::Result<()> {
    match &config.tls {
        FakeTls::Implicit(server) => {
            let tls = TlsAcceptor::from(server.clone()).accept(stream).await?;
            let mut io: BufReader<Box<dyn Io>> = BufReader::new(Box::new(tls));
            send(&mut io, &capabilities(config, true)).await?;
            session(&mut io, config, state, true).await?;
        }
        FakeTls::StartTls(server) => {
            let mut plain = BufReader::new(stream);
            send(&mut plain, &capabilities(config, false)).await?;
            if session(&mut plain, config, state, false).await? {
                let tls = TlsAcceptor::from(server.clone())
                    .accept(plain.into_inner())
                    .await?;
                let mut io: BufReader<Box<dyn Io>> = BufReader::new(Box::new(tls));
                send(&mut io, &capabilities(config, true)).await?;
                session(&mut io, config, state, true).await?;
            }
        }
        FakeTls::None => {
            let mut plain = BufReader::new(stream);
            send(&mut plain, &capabilities(config, false)).await?;
            session(&mut plain, config, state, false).await?;
        }
    }
    Ok(())
}

async fn send<S: Io>(io: &mut BufReader<S>, text: &str) -> std::io::Result<()> {
    io.get_mut().write_all(text.as_bytes()).await?;
    io.get_mut().flush().await
}

/// Reads one command: its tokens, literals included.
async fn read_command<S: Io>(io: &mut BufReader<S>) -> std::io::Result<Option<Vec<Token>>> {
    let mut tokens = Vec::new();
    let mut depth = 0;
    loop {
        let mut line = Vec::new();
        if io.read_until(b'\n', &mut line).await? == 0 {
            return Ok(None);
        }
        let line = line.strip_suffix(b"\r\n").unwrap_or(&line);
        let Ok(literal) = tokenize(line, &mut tokens, &mut depth) else {
            return Ok(Some(vec![Token::Atom("INVALID".into())]));
        };
        let Some(len) = literal else {
            return Ok(Some(tokens));
        };
        let mut bytes = vec![0; len];
        io.read_exact(&mut bytes).await?;
        tokens.push(Token::Str(bytes));
    }
}

fn text(token: Option<&Token>) -> String {
    match token {
        Some(Token::Str(s)) => String::from_utf8_lossy(s).into_owned(),
        Some(Token::Atom(a)) => a.clone(),
        _ => String::new(),
    }
}

fn bytes(token: Option<&Token>) -> Vec<u8> {
    match token {
        Some(Token::Str(s)) => s.clone(),
        _ => Vec::new(),
    }
}

/// The answer to a script that is checked (and stored if `store`).
fn judge(script: &[u8], quota: usize) -> (bool, String) {
    if script.len() > quota {
        return (false, "NO (QUOTA/MAXSIZE) \"Script is too large.\"".into());
    }
    let text = String::from_utf8_lossy(script);
    if text.contains("BROKEN") {
        let message = "line 3: error: unknown command 'BROKEN'.\r\nerror: validation failed.";
        return (false, format!("NO {{{}}}\r\n{message}", message.len()));
    }
    if text.contains("WARN") {
        return (
            true,
            "OK (WARNINGS) \"line 1: warning: be careful.\"".into(),
        );
    }
    (true, "OK".into())
}

/// Runs commands until `LOGOUT`, EOF, or `STARTTLS` (returns `true`).
#[allow(clippy::too_many_lines)] // one arm per command, kept together
async fn session<S: Io>(
    io: &mut BufReader<S>,
    config: &FakeSieveConfig,
    state: &Mutex<FakeSieveState>,
    tls: bool,
) -> std::io::Result<bool> {
    let mut authenticated = false;
    while let Some(tokens) = read_command(io).await? {
        let name = text(tokens.first()).to_ascii_uppercase();
        let stall = {
            let mut s = state.lock().unwrap();
            let seen = s.commands.iter().filter(|c| **c == name).count();
            s.commands.push(name.clone());
            let fire = s
                .hook
                .as_ref()
                .is_some_and(|h| h.command == name && h.nth == seen);
            if fire {
                if let Some(hook) = s.hook.take() {
                    (hook.run)(&mut s);
                }
            }
            s.stall
                .as_ref()
                .filter(|(command, _)| *command == name)
                .map(|(_, wait)| *wait)
        };
        if let Some(wait) = stall {
            tokio::time::sleep(wait).await;
        }
        let mut reply = String::new();
        match name.as_str() {
            "STARTTLS" if !tls && config.offer_starttls => {
                let extra = if config.inject_after_starttls {
                    "\"SASL\" \"PLAIN\"\r\n"
                } else {
                    ""
                };
                send(io, &format!("OK \"Begin TLS.\"\r\n{extra}")).await?;
                return Ok(true);
            }
            "AUTHENTICATE" => {
                let initial = text(tokens.get(2));
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(initial)
                    .unwrap_or_default();
                let parts: Vec<&[u8]> = decoded.split(|&b| b == 0).collect();
                let good = text(tokens.get(1)).eq_ignore_ascii_case("PLAIN")
                    && parts.len() == 3
                    && parts[1] == config.user.as_bytes()
                    && parts[2] == config.password.as_bytes();
                let custom = state.lock().unwrap().auth_reply.clone();
                if good && custom.is_none() {
                    authenticated = true;
                    reply.push_str("OK \"Logged in.\"");
                } else if let Some(custom) = custom.filter(|_| good) {
                    authenticated = custom.starts_with("OK");
                    reply.push_str(&custom);
                } else {
                    reply.push_str("NO \"Authentication failed.\"");
                }
            }
            "LOGOUT" => {
                send(io, "OK \"Logout completed.\"\r\n").await?;
                return Ok(false);
            }
            _ if !authenticated => reply.push_str("NO \"Authenticate first.\""),
            "LISTSCRIPTS" => {
                let s = state.lock().unwrap();
                for name in s.scripts.keys() {
                    reply.push_str(&q(name));
                    if s.active.as_deref() == Some(name) {
                        reply.push_str(" ACTIVE");
                    }
                    reply.push_str("\r\n");
                }
                reply.push_str("OK \"Listscripts completed.\"");
            }
            "GETSCRIPT" => {
                let name = text(tokens.get(1));
                let script = state.lock().unwrap().scripts.get(&name).cloned();
                match script {
                    Some(script) => {
                        let mut out = format!("{{{}}}\r\n", script.len()).into_bytes();
                        out.extend_from_slice(&script);
                        out.extend_from_slice(b"\r\nOK \"Getscript completed.\"\r\n");
                        io.get_mut().write_all(&out).await?;
                        io.get_mut().flush().await?;
                        continue;
                    }
                    None => reply.push_str("NO (NONEXISTENT) \"Script does not exist.\""),
                }
            }
            "PUTSCRIPT" => {
                let name = text(tokens.get(1));
                let script = bytes(tokens.get(2));
                let mut s = state.lock().unwrap();
                let (ok, answer) = if s.refuse_put.as_deref() == Some(name.as_str()) {
                    (false, "NO \"Not now.\"".to_owned())
                } else {
                    judge(&script, s.quota)
                };
                if ok {
                    s.scripts.insert(name, script);
                }
                reply.push_str(&answer);
            }
            "CHECKSCRIPT" if config.version => {
                let script = bytes(tokens.get(1));
                let quota = state.lock().unwrap().quota;
                reply.push_str(&judge(&script, quota).1);
            }
            "SETACTIVE" => {
                let name = text(tokens.get(1));
                let mut s = state.lock().unwrap();
                if name.is_empty() {
                    s.active = None;
                    reply.push_str("OK");
                } else if s.scripts.contains_key(&name) {
                    s.active = Some(name);
                    reply.push_str("OK");
                } else {
                    reply.push_str("NO (NONEXISTENT) \"There is no such script.\"");
                }
            }
            "HAVESPACE" => {
                let size: usize = text(tokens.get(2)).parse().unwrap_or(usize::MAX);
                if size > state.lock().unwrap().quota {
                    reply.push_str("NO (QUOTA/MAXSIZE) \"Script is too large.\"");
                } else {
                    reply.push_str("OK");
                }
            }
            _ => reply.push_str("NO \"Unknown command.\""),
        }
        reply.push_str("\r\n");
        send(io, &reply).await?;
    }
    Ok(false)
}
