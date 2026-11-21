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
//! - **Response deadline** ([`ResponseDeadline`]): a route may set an absolute
//!   deadline for writing its response (the attachment download does: 60
//!   seconds plus one second per 64 KiB). Past it, the connection is closed even
//!   if the client keeps reading slowly, so progress that resets the write
//!   timeout cannot hold the response's resources for hours. Once set, it is
//!   never cleared: such a response also sends `Connection: close`, so the
//!   connection serves no further request (a request pipelined behind it is
//!   never read). What the route hands to [`ResponseDeadline::hold`] (the
//!   download's slot) is kept until the connection has ended, that is until
//!   everything was flushed to the client or the connection was closed, not
//!   merely until the body was handed to the HTTP layer.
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

/// One connection's response deadline and what its response holds. The server
/// puts one (shared by every request of the connection) into each request's
/// extensions; a route that hands out a large body sets the deadline (the
/// attachment download does). Once it has passed, every write on the
/// connection fails with [`std::io::ErrorKind::TimedOut`] and the server drops
/// the connection, so the response (with what it holds) goes, however slowly
/// the client keeps reading.
///
/// The deadline is never cleared once set: a later request on the same
/// connection cannot lift it (the route also answers `Connection: close`, so
/// there is no later request). Values given to [`hold`](Self::hold) are dropped
/// only when the connection has ended.
#[derive(Debug, Clone, Default)]
pub struct ResponseDeadline(Arc<DeadlineInner>);

#[derive(Default)]
struct DeadlineInner {
    at: std::sync::Mutex<Option<tokio::time::Instant>>,
    /// Woken when the deadline is set.
    changed: tokio::sync::Notify,
    held: std::sync::Mutex<Vec<Box<dyn Send>>>,
}

impl std::fmt::Debug for DeadlineInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeadlineInner")
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

impl ResponseDeadline {
    /// Sets the deadline (an earlier one already set stays).
    pub fn set(&self, at: tokio::time::Instant) {
        {
            let mut current = self
                .0
                .at
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *current = Some(current.map_or(at, |c| c.min(at)));
        }
        self.0.changed.notify_waiters();
    }

    /// The deadline, if one is set.
    pub fn get(&self) -> Option<tokio::time::Instant> {
        *self
            .0
            .at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps `value` until the connection has ended (flushed and closed, or
    /// dropped at the deadline).
    pub fn hold(&self, value: impl Send + 'static) {
        self.0
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Box::new(value));
    }

    /// Drops what [`hold`](Self::hold) kept (the connection has ended).
    pub fn release(&self) {
        let held = std::mem::take(
            &mut *self
                .0
                .held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        drop(held);
    }

    /// Completes when the deadline has passed (never while none is set).
    pub async fn passed(&self) {
        loop {
            let notified = self.0.changed.notified();
            if let Some(at) = self.get() {
                tokio::time::sleep_until(at).await;
                return;
            }
            notified.await;
        }
    }
}

/// A stream whose writes fail with [`std::io::ErrorKind::TimedOut`] once the peer
/// has accepted no data for the timeout (it stopped reading), or once its
/// [`ResponseDeadline`] has passed. Reads are passed through unchanged.
#[derive(Debug)]
pub struct WriteTimeout<S> {
    inner: S,
    timeout: Duration,
    timer: Option<Pin<Box<tokio::time::Sleep>>>,
    deadline: ResponseDeadline,
    /// Called with the stream when it is dropped past the deadline.
    on_expiry: Option<fn(&S)>,
}

impl<S> WriteTimeout<S> {
    /// Wraps `inner`.
    pub fn new(inner: S, timeout: Duration) -> Self {
        Self::with_deadline(inner, timeout, ResponseDeadline::default())
    }

    /// Wraps `inner`, also ending writes at `deadline` when one is set.
    pub fn with_deadline(inner: S, timeout: Duration, deadline: ResponseDeadline) -> Self {
        Self {
            inner,
            timeout,
            timer: None,
            deadline,
            on_expiry: None,
        }
    }

    /// Calls `f` with the stream when it is dropped after the deadline passed
    /// (the server resets the connection then, see [`serve`]).
    #[must_use]
    pub fn on_expiry(mut self, f: fn(&S)) -> Self {
        self.on_expiry = Some(f);
        self
    }
}

impl<S> Drop for WriteTimeout<S> {
    fn drop(&mut self) {
        if let Some(f) = self.on_expiry {
            if self
                .deadline
                .get()
                .is_some_and(|at| tokio::time::Instant::now() >= at)
            {
                f(&self.inner);
            }
        }
    }
}

impl<S: Unpin> WriteTimeout<S> {
    /// Polls a write operation; while it is pending, a timer runs, reset by every
    /// completed operation. Past the response deadline, every write fails.
    fn timed<T>(
        &mut self,
        cx: &mut Context<'_>,
        op: impl FnOnce(Pin<&mut S>, &mut Context<'_>) -> Poll<std::io::Result<T>>,
    ) -> Poll<std::io::Result<T>> {
        let deadline = self.deadline.get();
        if deadline.is_some_and(|at| tokio::time::Instant::now() >= at) {
            self.timer = None;
            return Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the response was not taken in time",
            )));
        }
        if let Poll::Ready(result) = op(Pin::new(&mut self.inner), cx) {
            self.timer = None;
            return Poll::Ready(result);
        }
        let timeout = self.timeout;
        let timer = self.timer.get_or_insert_with(|| {
            let stall = tokio::time::Instant::now() + timeout;
            Box::pin(tokio::time::sleep_until(
                deadline.map_or(stall, |at| at.min(stall)),
            ))
        });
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
            let deadline = ResponseDeadline::default();
            let for_requests = deadline.clone();
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let mut req = req.map(Body::new);
                req.extensions_mut().insert(ConnectInfo::<SocketAddr>(peer));
                // The connection's deadline: set by a response that needs one,
                // never cleared by a later request.
                req.extensions_mut().insert(for_requests.clone());
                app.clone().oneshot(req)
            });
            let mut builder = http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                .header_read_timeout(header_timeout)
                .keep_alive(true);
            // Past the deadline the connection is reset rather than closed, so
            // what is still queued for the client (in the kernel too) is dropped
            // at once instead of trickling out to a slow reader.
            let stream = WriteTimeout::with_deadline(stream, write_timeout, deadline.clone())
                .on_expiry(|s: &tokio::net::TcpStream| {
                    let _ = s.set_zero_linger();
                });
            let mut conn = Box::pin(builder.serve_connection(TokioIo::new(stream), service));
            tokio::select! {
                r = conn.as_mut() => {
                    if let Err(err) = r {
                        tracing::debug!(%err, "connection ended with an error");
                    }
                }
                () = deadline.passed() => {
                    tracing::debug!("the response deadline passed; the connection is closed");
                }
                _ = close_rx.changed() => {
                    conn.as_mut().graceful_shutdown();
                    tokio::select! {
                        _ = conn.as_mut() => {}
                        () = deadline.passed() => {}
                    }
                }
            }
            // The connection is gone (flushed and closed, or dropped): what its
            // responses held goes now.
            drop(conn);
            deadline.release();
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

    /// A slow reader that keeps taking a little data (so the write timeout never
    /// fires) is cut off at the response deadline; without one it would be
    /// served for as long as it keeps reading.
    #[tokio::test(start_paused = true)]
    async fn a_slow_reader_is_cut_off_at_the_response_deadline() {
        let (server, mut client) = tokio::io::duplex(16);
        let deadline = ResponseDeadline::default();
        let mut server =
            WriteTimeout::with_deadline(server, Duration::from_secs(30), deadline.clone());
        let started = tokio::time::Instant::now();
        deadline.set(started + Duration::from_secs(60));
        let reader = tokio::spawn(async move {
            let mut b = [0; 1];
            // One byte every 10 seconds: always within the write timeout.
            while client.read(&mut b).await.unwrap_or(0) == 1 {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        let err = server.write_all(&[5; 4096]).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(60) && took <= Duration::from_secs(61),
            "{took:?}"
        );
        drop(server);
        reader.await.unwrap();
        // Never lifted: a later deadline does not move it back.
        deadline.set(started + Duration::from_secs(600));
        assert_eq!(deadline.get(), Some(started + Duration::from_secs(60)));
    }

    /// What a response holds is kept until the connection releases it, and the
    /// deadline wakes whoever waits for it.
    #[tokio::test(start_paused = true)]
    async fn held_values_live_until_released_and_the_deadline_wakes_waiters() {
        let deadline = ResponseDeadline::default();
        let token = Arc::new(());
        deadline.hold(token.clone());
        assert_eq!(Arc::strong_count(&token), 2);
        let started = tokio::time::Instant::now();
        let waiter = tokio::spawn({
            let d = deadline.clone();
            async move { d.passed().await }
        });
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!waiter.is_finished(), "no deadline yet");
        deadline.set(started + Duration::from_secs(10));
        waiter.await.unwrap();
        assert_eq!(started.elapsed(), Duration::from_secs(10));
        assert_eq!(Arc::strong_count(&token), 2, "kept until released");
        deadline.release();
        assert_eq!(Arc::strong_count(&token), 1);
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
