//! Connection handling: request timeout (paused time), and the header timeout and
//! connection cap over a real socket.

mod common;

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use common::TestServer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;
use wemailit_server::serve::{serve, ServeLimits, REQUEST_TIMEOUT};

/// A request body that never arrives.
struct Stalled;

impl HttpBody for Stalled {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        Poll::Pending
    }
}

/// L6: a request whose body never finishes is answered with 408 after the request
/// timeout (paused time: no real waiting).
#[tokio::test(start_paused = true)]
async fn a_stalled_request_gets_408() {
    let s = TestServer::new();
    let mut req = Request::post("/api/v1/auth/login")
        .header(header::HOST, "webmail.example.com")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::new(Stalled))
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(std::net::SocketAddr::from((
            [203, 0, 113, 9],
            1,
        ))));
    let started = tokio::time::Instant::now();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::REQUEST_TIMEOUT);
    assert!(started.elapsed() >= REQUEST_TIMEOUT);
}

async fn start(limits: ServeLimits) -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let s = TestServer::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let app = s.app.clone();
    tokio::spawn(async move {
        let _keep = s;
        serve(listener, app, limits, async {
            let _ = rx.await;
        })
        .await
        .unwrap();
    });
    (addr, tx)
}

const HEALTH: &[u8] =
    b"GET /api/v1/health HTTP/1.1\r\nHost: webmail.example.com\r\nConnection: close\r\n\r\n";

async fn read_all(stream: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf).await;
    String::from_utf8_lossy(&buf).into_owned()
}

/// L6: a client that never finishes its request head is disconnected.
#[tokio::test]
async fn slow_request_heads_are_cut_off() {
    let (addr, _stop) = start(ServeLimits {
        header_read_timeout: Duration::from_millis(300),
        ..ServeLimits::default()
    })
    .await;
    let mut slow = TcpStream::connect(addr).await.unwrap();
    slow.write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: webmail.example.com\r\n")
        .await
        .unwrap();
    let text = tokio::time::timeout(Duration::from_secs(5), read_all(&mut slow))
        .await
        .expect("the connection is closed by the header timeout");
    assert!(!text.contains("200 OK"), "{text}");

    // A normal request still works.
    let mut ok = TcpStream::connect(addr).await.unwrap();
    ok.write_all(HEALTH).await.unwrap();
    let text = tokio::time::timeout(Duration::from_secs(5), read_all(&mut ok))
        .await
        .unwrap();
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
}

/// The write timeout cuts off only clients that stop accepting data. A send
/// request over a real socket whose large body arrives slowly and whose answer
/// waits for the mail server, each far longer than the write and header timeouts,
/// is answered normally (`200`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_large_send_outlasts_the_write_timeout() {
    use base64::Engine as _;
    use common::mailfake::{self, ADA, ADA_PASSWORD, BEA};
    use wemailit_core::testing::FakeSmtpOptions;

    let smtp = FakeSmtpOptions {
        hold_after_data: true,
        ..FakeSmtpOptions::default()
    };
    let (fakes, s) = mailfake::start_with_smtp(smtp, |o| o).await;
    let mut c = s.client();
    assert_eq!(
        c.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c
        .send(
            axum::http::Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let cookies: Vec<String> = c.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let csrf = c.csrf.clone().unwrap();

    let limits = ServeLimits {
        header_read_timeout: Duration::from_millis(200),
        write_timeout: Duration::from_millis(200),
        ..ServeLimits::default()
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = s.app.clone();
    let (_stop, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        serve(listener, app, limits, async {
            let _ = rx.await;
        })
        .await
        .unwrap();
    });

    let file = vec![0x41_u8; 512 * 1024];
    let body = serde_json::to_vec(&serde_json::json!({
        "idempotencyKey": "slow-socket-1",
        "to": [{ "address": BEA }],
        "subject": "Slow Upload",
        "text": "A large attachment over a slow line.",
        "attachments": [{ "filename": "big.bin", "contentType": "application/octet-stream",
            "contentBase64": base64::engine::general_purpose::STANDARD.encode(&file) }],
    }))
    .unwrap();
    let head = format!(
        "POST /api/v1/mail/accounts/{account}/send HTTP/1.1\r\nHost: webmail.example.com\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nCookie: {}\r\n\
         X-CSRF-Token: {csrf}\r\nConnection: close\r\n\r\n",
        body.len(),
        cookies.join("; ")
    );
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    // About 1.6 seconds of upload, in pieces 100 ms apart.
    for chunk in body.chunks(body.len().div_ceil(16)) {
        stream.write_all(chunk).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The mail server holds the answer to the message for a second.
    let (reached, release) = fakes.smtp.held().unwrap();
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the message reached the mail server");
    tokio::time::sleep(Duration::from_secs(1)).await;
    release.notify_one();

    let text = tokio::time::timeout(Duration::from_secs(10), read_all(&mut stream))
        .await
        .expect("answered");
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert_eq!(fakes.smtp.messages().len(), 1);
}

/// L6: beyond the connection cap, new connections wait until one closes.
#[tokio::test]
async fn connections_beyond_the_cap_wait() {
    let (addr, _stop) = start(ServeLimits {
        max_connections: 1,
        header_read_timeout: Duration::from_secs(30),
        ..ServeLimits::default()
    })
    .await;
    let idle = TcpStream::connect(addr).await.unwrap();
    // Let the server accept the first connection.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut second = TcpStream::connect(addr).await.unwrap();
    second.write_all(HEALTH).await.unwrap();
    let mut first_byte = [0u8; 1];
    assert!(
        tokio::time::timeout(Duration::from_millis(500), second.read(&mut first_byte))
            .await
            .is_err(),
        "the second connection must not be served while the first is open"
    );
    drop(idle);
    let text = tokio::time::timeout(Duration::from_secs(5), read_all(&mut second))
        .await
        .expect("served once the first connection closed");
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
}
