//! `wemailit-server` binary.
//!
//! ```text
//! wemailit-server                 run the server (configured via WEMAILIT_* env vars)
//! wemailit-server --print-openapi print the OpenAPI document to stdout and exit
//! wemailit-server --healthcheck   GET /api/v1/health on the configured address; exit 0 if OK
//! wemailit-server --version       print the version and exit
//! wemailit-server reset-two-step <email> [--reason <text>]
//!                                 turn off two-step verification for one person
//! wemailit-server make-password-link <email> [--reason <text>] [--keep-current-password]
//!                                 print a one-time link to choose a new WeMailIt password
//! ```
//!
//! Internal, not in the help: `wemailit-server html-worker` is the HTML mail
//! helper process the server starts itself ([`html_worker`]).

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    process::ExitCode,
    time::Duration,
};

use anyhow::{Context, Result};
use tracing_subscriber::EnvFilter;
use wemailit_core::{HtmlWorker, WorkerCommand};
use wemailit_server::{
    api,
    config::{Config, LogFormat},
    crypto::{KeyOrigin, Keyring},
    serve::ServeLimits,
    AppState, ServerOptions,
};

const USAGE: &str = "\
Usage: wemailit-server [--print-openapi | --healthcheck | --version | --help]
       wemailit-server reset-two-step <email> [--reason <text>]
       wemailit-server make-password-link <email> [--reason <text>] [--keep-current-password]

reset-two-step turns off two-step verification for one person who lost both the
authenticator app and the recovery codes, signs them out everywhere and forgets
their trusted browsers. It works on the database in WEMAILIT_DATA_DIR and can run
while the server is running. It is recorded in the audit log.

make-password-link prints, once, a link with which one person (for example the
only administrator, who forgot their WeMailIt password) chooses a new WeMailIt
password. It works once, for 24 hours; WeMailIt keeps only a fingerprint of it.
Their current password stops working and they are signed out everywhere, unless
--keep-current-password is given. Two-step verification, keys, linked desktop
apps and the Mailcow mailbox password do not change. It is recorded in the audit
log (never the link).

Configuration is read from environment variables:
  WEMAILIT_BIND                  listen address           (default 127.0.0.1:8080)
  WEMAILIT_WEB_DIR               built web client dir     (default web/dist)
  WEMAILIT_DATA_DIR              server data directory    (default data)
  WEMAILIT_SECRET_KEY[_FILE]     master key, base64       (default: generated in the data dir)
  WEMAILIT_SECRET_KEY_PREVIOUS[_FILE]  older keys for rotation
  WEMAILIT_PUBLIC_URL            public origin, e.g. https://webmail.example.com
  WEMAILIT_TRUSTED_PROXIES       reverse proxy IPs/CIDRs  (default none)
  WEMAILIT_INSECURE_DEV_COOKIES  true only for local development over plain HTTP
  WEMAILIT_LOG                   log filter               (default info)
  WEMAILIT_LOG_FORMAT            text | json              (default text)
  WEMAILIT_AUDIT_MAX_ROWS        audit log entries kept   (default 100000)
  WEMAILIT_AUDIT_RETENTION_DAYS  audit log age limit      (default 365; 0: none)
  WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER     mail accounts per person      (default 20)
  WEMAILIT_MAIL_MAX_MESSAGES_PER_ACCOUNT  messages kept per account     (default 250000)
  WEMAILIT_MAIL_MAX_CONNECTIONS           mail server connections       (default 64)
  WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER  ... per person                (default 4)
  WEMAILIT_MAIL_MAX_MESSAGE_MB            largest message downloaded    (default 64)
  WEMAILIT_MAILBOX_LOGIN_CONCURRENCY      mailbox password checks at once (default 4)
  WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE       people Mailbox Login may create (default 1000)
  WEMAILIT_SSO_MAX_PEOPLE                 people single sign-on may create (default 1000)
  WEMAILIT_HTML_WORKER_MEMORY_MB          memory per HTML mail display  (default 256, at least 250)
  WEMAILIT_HTML_WORKER                    process | in-process (development only)
  WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS   1 to let a release build use in-process
  WEMAILIT_BACKGROUND_SYNC_MINUTES        background mail sync interval (default 5; 0: off)
";

/// The HTML mail worker's memory limit where the operating system gives none
/// (Linux uses `setrlimit`, see `wemailit_core::html_worker`): the system
/// allocator behind a counter. Unlimited in the server; the worker sets its
/// limit before it reads its request, and an allocation past it aborts the
/// worker.
#[cfg(not(target_os = "linux"))]
#[global_allocator]
static ALLOCATOR: cap::Cap<std::alloc::System> = cap::Cap::new(std::alloc::System, usize::MAX);

/// The hidden subcommand that starts an HTML mail worker (see [`html_worker`]).
const HTML_WORKER: &str = "html-worker";

fn main() -> ExitCode {
    // Before anything else, and without reading the configuration: the worker
    // does nothing but its one request.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(HTML_WORKER)) {
        return html_worker();
    }
    let arg = std::env::args().nth(1);
    let result = match arg.as_deref() {
        None => run_server(),
        Some("--print-openapi") => api::openapi_pretty_json()
            .map(|json| print!("{json}"))
            .context("serialising the OpenAPI document"),
        Some("--healthcheck") => healthcheck(),
        Some("reset-two-step") => match reset_two_step(std::env::args().skip(2).collect()) {
            Ok(()) => Ok(()),
            Err(ResetError::Usage(msg)) => {
                eprintln!(
                    "{msg}

{USAGE}"
                );
                return ExitCode::from(2);
            }
            Err(ResetError::Failed(e)) => Err(e),
        },
        Some("make-password-link") => {
            match make_password_link(std::env::args().skip(2).collect()) {
                Ok(()) => Ok(()),
                Err(ResetError::Usage(msg)) => {
                    eprintln!("{msg}\n\n{USAGE}");
                    return ExitCode::from(2);
                }
                Err(ResetError::Failed(e)) => Err(e),
            }
        }
        Some("--version" | "-V") => {
            println!("wemailit-server {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--help" | "-h") => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => {
            eprintln!("unknown argument: {other}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// `html-worker`: not for people (not in the help). The server starts its own
/// executable with this subcommand to sanitise one HTML message in a separate
/// process with a memory limit (`wemailit_core::html_worker`). It reads one
/// request from standard input, writes one response to standard output and
/// exits: no configuration, no logging, no database, no network. It refuses
/// any further argument and a terminal on standard input.
fn html_worker() -> ExitCode {
    use std::io::IsTerminal;
    if std::env::args_os().count() != 2 {
        eprintln!("{HTML_WORKER} takes no arguments");
        return ExitCode::from(wemailit_core::html_worker::EXIT_BAD_REQUEST);
    }
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprintln!("{HTML_WORKER} is started by wemailit-server itself; it is not a command");
        return ExitCode::from(wemailit_core::html_worker::EXIT_BAD_REQUEST);
    }
    ExitCode::from(wemailit_core::html_worker_main(
        stdin,
        std::io::stdout().lock(),
        HEAP_LIMIT,
    ))
}

/// Sets the worker's allocator limit ([`ALLOCATOR`]).
#[cfg(not(target_os = "linux"))]
fn set_heap_limit(bytes: u64) -> bool {
    usize::try_from(bytes).is_ok_and(|limit| ALLOCATOR.set_limit(limit).is_ok())
}

/// The allocator limit the worker gets: none on Linux (the operating system
/// limits it there).
#[cfg(not(target_os = "linux"))]
const HEAP_LIMIT: Option<&dyn Fn(u64) -> bool> = Some(&set_heap_limit);
#[cfg(target_os = "linux")]
const HEAP_LIMIT: Option<&dyn Fn(u64) -> bool> = None;

enum ResetError {
    Usage(String),
    Failed(anyhow::Error),
}

/// `reset-two-step <email> [--reason <text>]`.
fn reset_two_step(args: Vec<String>) -> std::result::Result<(), ResetError> {
    let mut email = None;
    let mut reason = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--reason" => {
                reason = Some(
                    it.next()
                        .ok_or_else(|| ResetError::Usage("--reason needs a text".to_owned()))?,
                );
            }
            _ if a.starts_with("--") => {
                return Err(ResetError::Usage(format!("unknown option: {a}")));
            }
            _ if email.is_none() => email = Some(a),
            _ => return Err(ResetError::Usage(format!("unexpected argument: {a}"))),
        }
    }
    let email = email
        .ok_or_else(|| ResetError::Usage("reset-two-step needs an email address".to_owned()))?;
    let config = Config::from_env().map_err(ResetError::Failed)?;
    let database = config
        .database(|k| std::env::var(k).ok())
        .map_err(ResetError::Failed)?;
    for warning in wemailit_server::config::database_warnings(&database) {
        eprintln!("warning: {warning}");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let report =
        wemailit_server::two_step::reset_from_command(&database, &email, reason.as_deref(), now)
            .map_err(ResetError::Failed)?;
    println!(
        "Two-step verification {} for {}. They are signed out everywhere and their trusted \
         browsers are forgotten. If the policy requires it, they set it up again at their \
         next sign-in.",
        if report.was_enabled {
            "is now off"
        } else {
            "was already off"
        },
        report.email
    );
    Ok(())
}

/// `make-password-link <email> [--reason <text>] [--keep-current-password]`
/// (Reset WeMailIt Password, D11). Prints the link once on standard output.
fn make_password_link(args: Vec<String>) -> std::result::Result<(), ResetError> {
    let mut email = None;
    let mut reason = None;
    let mut stop = true;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--reason" => {
                reason = Some(
                    it.next()
                        .ok_or_else(|| ResetError::Usage("--reason needs a text".to_owned()))?,
                );
            }
            "--keep-current-password" => stop = false,
            _ if a.starts_with("--") => {
                return Err(ResetError::Usage(format!("unknown option: {a}")));
            }
            _ if email.is_none() => email = Some(a),
            _ => return Err(ResetError::Usage(format!("unexpected argument: {a}"))),
        }
    }
    let email = email
        .ok_or_else(|| ResetError::Usage("make-password-link needs an email address".to_owned()))?;
    let config = Config::from_env().map_err(ResetError::Failed)?;
    let database = config
        .database(|k| std::env::var(k).ok())
        .map_err(ResetError::Failed)?;
    for warning in wemailit_server::config::database_warnings(&database) {
        eprintln!("warning: {warning}");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let made =
        api::password_links::make_from_command(&database, &email, reason.as_deref(), stop, now)
            .map_err(ResetError::Failed)?;
    let hours = (made.expires_at - now) / 3600;
    if let Some(origin) = config.public_origin.as_deref() {
        println!("{}", api::password_links::link_url(origin, &made.token));
    } else {
        println!("{}", api::password_links::link_url("", &made.token));
        eprintln!(
            "WEMAILIT_PUBLIC_URL is not set: put this server's address (for example \
             https://webmail.example.com) in front of the link."
        );
    }
    eprintln!(
        "This password link for {} is shown once and works once, for {hours} hours. Pass it \
         on by a channel you trust. {}Their Mailcow mailbox password has not changed. \
         Recorded in the audit log.",
        made.email,
        if made.password_stopped {
            "Their current WeMailIt password has stopped working and they are signed out \
             everywhere. "
        } else {
            "Their current WeMailIt password keeps working until the new one is set. "
        }
    );
    Ok(())
}

fn run_server() -> Result<()> {
    refuse_test_build(wemailit_core::TEST_SUPPORT)?;
    let config = Config::from_env()?;
    init_logging(&config)?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting async runtime")?
        .block_on(serve(config))
}

/// Refuses to serve from a build with the engine's test hooks compiled in (the
/// `test-support` feature, for tests only), whatever the build profile.
fn refuse_test_build(marker: Option<&str>) -> Result<()> {
    match marker {
        Some(marker) => anyhow::bail!(
            "this wemailit-server was built with test-only code ({marker}) and must not \
             serve; build it without the test-support feature (cargo build --release -p \
             wemailit-server)"
        ),
        None => Ok(()),
    }
}

fn init_logging(config: &Config) -> Result<()> {
    let filter = EnvFilter::try_new(&config.log_filter)
        .with_context(|| format!("invalid WEMAILIT_LOG filter {:?}", config.log_filter))?;
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    match config.log_format {
        LogFormat::Text => builder.init(),
        LogFormat::Json => builder.json().init(),
    }
    Ok(())
}

async fn serve(config: Config) -> Result<()> {
    if !config.web_dir.join("index.html").is_file() {
        tracing::warn!(
            web_dir = %config.web_dir.display(),
            "web client not found (no index.html); only the API will be useful"
        );
    }
    if !config.secure_cookies {
        tracing::warn!(
            "WEMAILIT_INSECURE_DEV_COOKIES is on: cookies are not marked Secure and HSTS is off. \
             Use this only for local development over plain HTTP."
        );
    }
    if config.proxy_setup_unclear() {
        tracing::warn!(
            bind = %config.bind,
            "WEMAILIT_TRUSTED_PROXIES is not set while listening on a non-loopback address. \
             WeMailIt must run behind a reverse proxy; if one is in front of it, set \
             WEMAILIT_TRUSTED_PROXIES to the address it connects from, or every client will \
             share the proxy's sign-in limits. Exposing WeMailIt directly is not supported."
        );
    }
    for range in config.trusted_proxies.broad_entries() {
        tracing::warn!(
            range = %range,
            "WEMAILIT_TRUSTED_PROXIES trusts a whole private network block or more: every \
             host in it can claim any client address and dodge the per-address sign-in \
             limits. List only the address your reverse proxy connects from (see \
             docs/install.md)."
        );
    }
    // Before the key: a generated key file goes into the data directory.
    wemailit_server::create_data_dir(&config.data_dir)?;
    let keys = Keyring::load(&|k| std::env::var(k).ok(), &config.data_dir)?;
    match keys.origin() {
        KeyOrigin::Generated(path) => tracing::warn!(
            path = %path.display(),
            key_id = keys.current_id(),
            "generated a new master key; back it up together with the data directory"
        ),
        origin => tracing::info!(key_id = keys.current_id(), ?origin, "master key loaded"),
    }
    let database = config.database(|k| std::env::var(k).ok())?;
    tracing::info!(database = %database.redacted(), "server database");
    for warning in wemailit_server::config::database_warnings(&database) {
        tracing::warn!("{warning}");
    }
    tracing::info!(
        schema = %config.database_mail_schema,
        "mail store: same database, schema of its own"
    );
    let mut options = ServerOptions::new(&config.data_dir, database);
    options.mail_schema = config.database_mail_schema.clone();
    options.secure_cookies = config.secure_cookies;
    options.trusted_proxies = config.trusted_proxies.clone();
    options.public_origin = config.public_origin.clone();
    options.audit_limits = config.audit_limits;
    options.mail = config.mail.options();
    options.mail.picture_deny = config.images_deny.clone();
    options.mail.html_worker = html_worker_setting(&config)?;
    check_html_worker(&options.mail.html_worker, &options.mail.limits).await;
    options.sso.max_people = config.sso_max_people;
    options.import = config.import;
    let engine_limits = options.mail.limits.clone();
    let state = AppState::open(options, keys)?;
    let _housekeeping = state.spawn_housekeeping();
    // Send Later and Snooze while people are signed out (`later`).
    let _later = wemailit_server::later::spawn(&state);
    let background =
        state.start_configured_background_sync(config.background_sync_minutes, &engine_limits)?;
    if background.is_none() {
        tracing::info!("background mail sync is off (WEMAILIT_BACKGROUND_SYNC_MINUTES=0)");
    }

    let app = wemailit_server::app(&state, &config.web_dir);
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    let limits = ServeLimits::default();
    tracing::info!(
        addr = %listener.local_addr()?,
        web_dir = %config.web_dir.display(),
        data_dir = %config.data_dir.display(),
        version = wemailit_core::VERSION,
        max_connections = limits.max_connections,
        write_timeout_seconds = limits.write_timeout.as_secs(),
        "wemailit-server listening"
    );
    let served = wemailit_server::serve::serve(listener, app, limits, shutdown_signal()).await;
    // People's Mailcow changes that outlived their request record their outcome
    // first (each is bounded; see mailcow_control::CHANGE_WORST_CASE).
    if !state
        .finish_mailcow_changes(wemailit_server::mailcow_control::CHANGE_WORST_CASE)
        .await
    {
        tracing::warn!("a Mailcow sign-in change was still running at shutdown; its person stays \"not known\"");
    }
    // Before the engine goes: background syncs end with the server.
    if let Some(background) = background {
        background.stop().await;
    }
    served.context("server error")?;
    tracing::info!("shut down cleanly");
    Ok(())
}

/// How HTML mail is sanitised: in a helper process (this executable's
/// `html-worker`), unless `WEMAILIT_HTML_WORKER=in-process`.
fn html_worker_setting(config: &Config) -> Result<HtmlWorker> {
    if config.html_in_process {
        // A release build gets here only with WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS
        // set (see config.rs).
        tracing::warn!(
            "WEMAILIT_HTML_WORKER is in-process: HTML mail is sanitised inside the server \
             process, without a memory limit or a kill. Use this only for development."
        );
        return Ok(HtmlWorker::InProcess);
    }
    let command = WorkerCommand::current_exe(HTML_WORKER)
        .context("finding this executable to start the HTML mail helper process")?;
    tracing::info!(
        memory_limit_mb = config.mail.html_worker_memory_mb,
        limits = wemailit_core::html_worker::worker_memory_limit_kind(HEAP_LIMIT.is_some()),
        "HTML mail is sanitised in a helper process with a memory limit and a wall-clock kill"
    );
    Ok(HtmlWorker::Process(command))
}

/// Sanitises a tiny message once with `worker`
/// ([`wemailit_core::html_worker::self_check`]), so that a helper process
/// that cannot start (a read-only or `noexec` mount, a missing executable) is
/// reported at start-up rather than at the first message. Not fatal: HTML
/// mail is then shown as text with a notice.
async fn check_html_worker(worker: &HtmlWorker, limits: &wemailit_core::EngineLimits) {
    if *worker == HtmlWorker::InProcess {
        return;
    }
    if let Err(problem) = wemailit_core::html_worker::self_check(worker, limits).await {
        tracing::error!(
            %problem,
            "the HTML mail helper process does not work; HTML mail will be shown as text"
        );
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "failed to listen for Ctrl+C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                tracing::error!(%err, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown signal received, draining connections");
}

/// Minimal HTTP/1.0 probe used by container health checks, so the runtime image
/// needs no curl/wget.
fn healthcheck() -> Result<()> {
    let config = Config::from_env()?;
    let mut addr = config.bind;
    // A wildcard bind address is not connectable; probe loopback instead.
    if addr.ip().is_unspecified() {
        addr = if addr.is_ipv4() {
            SocketAddr::from((Ipv4Addr::LOCALHOST, addr.port()))
        } else {
            SocketAddr::from((Ipv6Addr::LOCALHOST, addr.port()))
        };
    }
    let timeout = Duration::from_secs(3);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .with_context(|| format!("connecting to {addr}"))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "GET /api/v1/health HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let status_line = response.lines().next().unwrap_or_default();
    anyhow::ensure!(
        status_line.split_whitespace().nth(1) == Some("200"),
        "unhealthy: {status_line:?}"
    );
    println!("ok");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_with_test_code_refuses_to_serve() {
        let err = refuse_test_build(Some("MARKER")).unwrap_err().to_string();
        assert!(err.contains("test-only code"), "{err}");
        assert!(refuse_test_build(None).is_ok());
    }
}
