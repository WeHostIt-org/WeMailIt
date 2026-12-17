//! A local https site on 127.0.0.1 serving one calendar, for subscriptions
//! (the engine may fetch from it only through the test-only
//! `TestHooks::allow_feed_loopback_port`), and a server that may read it.

#![allow(dead_code)] // not every test binary uses every helper

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wemailit_core::testing::{FakeContacts, FakeSmtpOptions};

use super::mailfake::{self, MailFakes};
use super::TestServer;

/// Serves whatever calendar it was last given at every address; counts what
/// it was asked.
pub struct FeedSite {
    pub port: u16,
    pub cert: Vec<u8>,
    body: Arc<Mutex<Vec<u8>>>,
    asked: Arc<AtomicUsize>,
}

impl FeedSite {
    pub async fn start(body: &[u8]) -> Self {
        let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let cert = certified.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der()),
        );
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = Arc::new(Mutex::new(body.to_vec()));
        let asked = Arc::new(AtomicUsize::new(0));
        let (served, counted) = (Arc::clone(&body), Arc::clone(&asked));
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let served = Arc::clone(&served);
                let counted = Arc::clone(&counted);
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    counted.fetch_add(1, Ordering::SeqCst);
                    let body = served.lock().unwrap().clone();
                    let out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/calendar; charset=utf-8\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = tls.write_all(out.as_bytes()).await;
                    let _ = tls.write_all(&body).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Self {
            port,
            cert: cert.to_vec(),
            body,
            asked,
        }
    }

    /// The calendar's address (`https://127.0.0.1:<port>/team-days.ics`).
    pub fn address(&self) -> String {
        format!("https://127.0.0.1:{}/team-days.ics", self.port)
    }

    /// Serves `body` from now on.
    pub fn serve(&self, body: &[u8]) {
        *self.body.lock().unwrap() = body.to_vec();
    }

    /// How many requests it answered.
    pub fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

/// The fake mail servers, `contacts` as the calendar service and a server
/// whose engine may read calendars from `site` (and whose people may ask
/// for any number of fetches, without waiting between refreshes).
pub async fn start(contacts: &FakeContacts, site: Option<&FeedSite>) -> (MailFakes, TestServer) {
    let roots: Vec<Vec<u8>> = site.map(|s| s.cert.clone()).into_iter().collect();
    let port = site.map(|s| s.port);
    mailfake::start_trusting(
        FakeSmtpOptions::default(),
        Some(contacts),
        &roots,
        |mut o| {
            o.test_hooks = o.test_hooks.with_feed_budget(1000, 0);
            if let Some(port) = port {
                o.test_hooks = o.test_hooks.allow_feed_loopback_port(port);
            }
            o
        },
        |b| b,
    )
    .await
}
