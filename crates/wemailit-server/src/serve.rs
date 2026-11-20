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
//! - **Write timeout** ([`ServeLimits::write_timeout`], 30 seconds): when the
//!   client accepts no response data for this long (it stopped reading), the
//!   connection is closed, so a slow reader cannot hold a connection and the
//!   response's resources indefinitely. It measures stalls only, not how long a
//!   request or response takes, so it applies unchanged to the send route: the
//!   upload of a large body is reading (never timed), and while the route waits
//!   for the mail server nothing is being written (no timer runs).
//! - **Connection cap** ([`ServeLimits::max_connections`], 1024): beyond this many
//!   open connections, new ones wait in the operating system's accept queue until
//!   one closes.
//!
//! Only HTTP/1.1 is served (the reverse proxy speaks HTTP/2 or HTTP/3 to browsers).

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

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
    /// How long a write may wait for the client to accept data before the
    /// connection is closed.
    pub write_timeout: Duration,
}

impl Default for ServeLimits {
    fn default() -> Self {
        Self {
            header_read_timeout: Duration::from_secs(10),
            max_connections: 1024,
            shutdown_grace: Duration::from_secs(30),
            write_timeout: Duration::from_secs(30),
        }
    }
}

/// A stream whose writes fail with [`std::io::ErrorKind::TimedOut`] once the peer
/// has accepted no data for the timeout (it stopped reading). Reads are passed
/// through unchanged.
#[derive(Debug)]
pub struct WriteTimeout<S> {
    inner: S,
    timeout: Duration,
    timer: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<S> WriteTimeout<S> {
    /// Wraps `inner`.
    pub fn new(inner: S, timeout: Duration) -> Self {
        Self {
            inner,
            timeout,
            timer: None,
        }
    }
}

impl<S: Unpin> WriteTimeout<S> {
    /// Polls a write operation; while it is pending, a timer runs, reset by every
    /// completed operation.
    fn timed<T>(
        &mut self,
        cx: &mut Context<'_>,
        op: impl FnOnce(Pin<&mut S>, &mut Context<'_>) -> Poll<std::io::Result<T>>,
    ) -> Poll<std::io::Result<T>> {
        if let Poll::Ready(result) = op(Pin::new(&mut self.inner), cx) {
            self.timer = None;
            return Poll::Ready(result);
        }
        let timeout = self.timeout;
        let timer = self
            .timer
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => {
                self.timer = None;
                Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the client accepted no data in time",
                )))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WriteTimeout<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for WriteTimeout<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.timed(cx, |s, cx| s.poll_write(cx, buf))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        self.timed(cx, |s, cx| s.poll_write_vectored(cx, bufs))
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.timed(cx, AsyncWrite::poll_flush)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.timed(cx, AsyncWrite::poll_shutdown)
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
        let write_timeout = limits.write_timeout;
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
            let stream = WriteTimeout::new(stream, write_timeout);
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

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    /// A client that stops reading: the write fails after the timeout instead of
    /// waiting forever; one that reads in time is unaffected.
    #[tokio::test(start_paused = true)]
    async fn writes_to_a_client_that_stops_reading_time_out() {
        let (server, mut client) = tokio::io::duplex(8);
        let mut server = WriteTimeout::new(server, Duration::from_secs(30));
        // Fits the pipe; then the client reads it, and the timer starts over.
        server.write_all(&[1; 8]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(29)).await;
        let mut buf = [0; 8];
        client.read_exact(&mut buf).await.unwrap();
        server.write_all(&[2; 8]).await.unwrap();
        // The pipe is full and nobody reads.
        let started = tokio::time::Instant::now();
        let err = server.write_all(&[3; 8]).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed(), Duration::from_secs(30));
    }

    /// The send route's shape: a body read for minutes and a wait of minutes with
    /// nothing to write, then a response larger than the pipe to a client that
    /// keeps reading. Nothing times out: only stalled writes are timed.
    #[tokio::test(start_paused = true)]
    async fn long_requests_that_keep_moving_are_not_cut_off() {
        let (server, mut client) = tokio::io::duplex(64 * 1024);
        let mut server = WriteTimeout::new(server, Duration::from_secs(30));
        let upload = tokio::spawn(async move {
            for _ in 0..300 {
                client.write_all(&[7; 1024]).await.unwrap();
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            client
        });
        let mut received = 0;
        let mut buf = vec![0; 4096];
        while received < 300 * 1024 {
            received += server.read(&mut buf).await.unwrap();
        }
        let mut client = upload.await.unwrap();
        // Waiting for the mail server (the route allows 10 minutes).
        tokio::time::sleep(Duration::from_mins(9)).await;
        let reader = tokio::spawn(async move {
            let mut total = 0;
            let mut b = [0; 4096];
            loop {
                let n = client.read(&mut b).await.unwrap();
                if n == 0 {
                    break total;
                }
                total += n;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        server.write_all(&vec![9; 1024 * 1024]).await.unwrap();
        server.shutdown().await.unwrap();
        assert_eq!(reader.await.unwrap(), 1024 * 1024);
    }
}
