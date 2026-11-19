//! `wemailit-server` binary.
//!
//! ```text
//! wemailit-server                 run the server (configured via WEMAILIT_* env vars)
//! wemailit-server --print-openapi print the OpenAPI document to stdout and exit
//! wemailit-server --healthcheck   GET /api/v1/health on the configured address; exit 0 if OK
//! wemailit-server --version       print the version and exit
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
    AppState,
};

const USAGE: &str = "\
Usage: wemailit-server [--print-openapi | --healthcheck | --version | --help]

Configuration is read from environment variables:
  WEMAILIT_BIND        listen address        (default 127.0.0.1:8080)
  WEMAILIT_WEB_DIR     built web client dir  (default web/dist)
  WEMAILIT_LOG         log filter            (default info)
  WEMAILIT_LOG_FORMAT  text | json           (default text)
";

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    let result = match arg.as_deref() {
        None => run_server(),
        Some("--print-openapi") => {
            print!("{}", api::openapi_pretty_json());
            Ok(())
        }
        Some("--healthcheck") => healthcheck(),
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

fn run_server() -> Result<()> {
    let config = Config::from_env()?;
    init_logging(&config)?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting async runtime")?
        .block_on(serve(config))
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
    let app = wemailit_server::app(AppState::default(), &config.web_dir);
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    tracing::info!(
        addr = %listener.local_addr()?,
        web_dir = %config.web_dir.display(),
        version = wemailit_core::VERSION,
        "wemailit-server listening"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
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
