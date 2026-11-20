//! Accepting HTTP connections.
//!
//! WeMailIt is meant to run behind a reverse proxy, but it still protects itself
//! against slow or numerous connections:
//!
//! - **Header read timeout** ([`ServeLimits::header_read_timeout`], 10 seconds): a
//!   client must send a complete request head within this time after connecting, and
//!   again after each response on a kept-alive connection; otherwise the connection
//!   is closed. This also closes idle keep-alive connections.
//! - **Request timeout** ([`REQUEST_TIMEOUT`], 30 seconds, applied in
//!   [`crate::app`]): reading the body and producing the response must finish in
//!   this time, or the server answers `408 Request Timeout`. Sending mail
//!   ([`SEND_REQUEST_TIMEOUT`], 10 minutes) is the one exception.
//! - **Connection cap** ([`ServeLimits::max_connections`], 1024): beyond this many
//!   open connections, new ones wait in the operating system's accept queue until
//!   one closes.
//!
//! Only HTTP/1.1 is served (the reverse proxy speaks HTTP/2 or HTTP/3 to browsers).

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::{body::Body, extract::ConnectInfo, Router};
use hyper::{body::Incoming, server::conn::http1, Request};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tower::ServiceExt as _;

/// Longest time to read a request body and produce the response.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// [`REQUEST_TIMEOUT`] for `POST /api/v1/mail/accounts/{accountId}/send`, which
/// uploads attachments and waits for the mail server. Its body must also arrive
/// within the route's own, size-dependent deadline (see `api::send`).
pub const SEND_REQUEST_TIMEOUT: Duration = Duration::from_mins(10);

/// Connection limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServeLimits {
    /// Time allowed to send a complete request head (also the keep-alive idle time).
    pub header_read_timeout: Duration,
    /// Open connections at most.
    pub max_connections: usize,
    /// How long shutdown waits for open requests to finish.
    pub shutdown_grace: Duration,
}

impl Default for ServeLimits {
    fn default() -> Self {
        Self {
            header_read_timeout: Duration::from_secs(10),
            max_connections: 1024,
            shutdown_grace: Duration::from_secs(30),
        }
    }
}

/// Serves `app` on `listener` until `shutdown` completes, then lets open requests
/// finish (up to [`ServeLimits::shutdown_grace`]). Each request carries
/// [`ConnectInfo<SocketAddr>`] with the peer address.
///
/// # Errors
///
/// Only if the connection limiter is closed, which does not happen.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    limits: ServeLimits,
    shutdown: impl Future<Output = ()>,
) -> std::io::Result<()> {
    let max = limits.max_connections.clamp(1, 1 << 20);
    let permits = Arc::new(Semaphore::new(max));
    let (close_tx, close_rx) = watch::channel(false);
    let mut shutdown = std::pin::pin!(shutdown);
    let mut full_logged = false;
    loop {
        if permits.available_permits() == 0 && !full_logged {
            tracing::warn!(
                max_connections = max,
                "connection limit reached; new connections wait until one closes"
            );
            full_logged = true;
        }
        let permit = tokio::select! {
            p = permits.clone().acquire_owned() => p.map_err(std::io::Error::other)?,
            () = &mut shutdown => break,
        };
        if permits.available_permits() > max / 2 {
            full_logged = false;
        }
        let (stream, peer) = tokio::select! {
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(err) => {
                    // Usually out of file descriptors; back off briefly.
                    tracing::debug!(%err, "accepting a connection failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let app = app.clone();
        let mut close_rx = close_rx.clone();
        let header_timeout = limits.header_read_timeout;
        tokio::spawn(async move {
            let _permit = permit;
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let mut req = req.map(Body::new);
                req.extensions_mut().insert(ConnectInfo::<SocketAddr>(peer));
                app.clone().oneshot(req)
            });
            let mut builder = http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                .header_read_timeout(header_timeout)
                .keep_alive(true);
            let conn = builder.serve_connection(TokioIo::new(stream), service);
            let mut conn = std::pin::pin!(conn);
            tokio::select! {
                r = conn.as_mut() => {
                    if let Err(err) = r {
                        tracing::debug!(%err, "connection ended with an error");
                    }
                }
                _ = close_rx.changed() => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.as_mut().await;
                }
            }
        });
    }
    drop(listener);
    let _ = close_tx.send(true);
    let all = u32::try_from(max).unwrap_or(u32::MAX);
    if tokio::time::timeout(limits.shutdown_grace, permits.acquire_many(all))
        .await
        .is_err()
    {
        tracing::warn!("some connections were still open at shutdown");
    }
    Ok(())
}
