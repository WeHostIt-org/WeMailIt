//! `wemailit-server` binary.
//!
//! ```text
//! wemailit-server                 run the server (configured via WEMAILIT_* env vars)
//! wemailit-server --print-openapi print the OpenAPI document to stdout and exit
//! wemailit-server --healthcheck   GET /api/v1/health on the configured address; exit 0 if OK
//! wemailit-server --version       print the version and exit
//! wemailit-server reset-two-step <email> [--reason <text>]
//!                                 turn off two-step verification for one person
//! ```

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    process::ExitCode,
    time::Duration,
};

use anyhow::{Context, Result};
use tracing_subscriber::EnvFilter;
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

reset-two-step turns off two-step verification for one person who lost both the
authenticator app and the recovery codes, signs them out everywhere and forgets
their trusted browsers. It works on the database in WEMAILIT_DATA_DIR and can run
while the server is running. It is recorded in the audit log.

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
";

fn main() -> ExitCode {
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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let report = wemailit_server::two_step::reset_from_command(
        &config.data_dir,
        &email,
        reason.as_deref(),
        now,
    )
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
    let mut options = ServerOptions::new(&config.data_dir);
    options.secure_cookies = config.secure_cookies;
    options.trusted_proxies = config.trusted_proxies.clone();
    options.public_origin = config.public_origin.clone();
    options.audit_limits = config.audit_limits;
    options.mail = config.mail.options();
    options.sso.max_people = config.sso_max_people;
    let state = AppState::open(options, keys)?;
    let _housekeeping = state.spawn_housekeeping();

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
    wemailit_server::serve::serve(listener, app, limits, shutdown_signal())
        .await
        .context("server error")?;
    tracing::info!("shut down cleanly");
    Ok(())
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
