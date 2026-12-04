//! An in-process fake DAV server for tests (compiled only for `cargo test`):
//! HTTP/1.1 over TLS (or plain, to test the refusal) on `127.0.0.1`, shaped
//! like `SOGo` as Mailcow serves it.
//!
//! - `/.well-known/caldav` and `/.well-known/carddav`: a redirect to
//!   `/`SOGo`/dav/` (or wherever a test says), `404`, or the root itself.
//! - `/`SOGo`/dav/` answers `current-user-principal`; the principal answers
//!   both home sets; each home lists its collections (and any extra raw
//!   members a test adds); each collection lists its items, answers
//!   `sync-collection` from its change log, the multigets and `GET`.
//! - Every request is logged with its `Authorization` header and body.
//! - Canned answers per method and path replace all of that, with optional
//!   delays, a trickled body, no `Content-Length`, or a wrong one.
//!
//! The XML uses other prefixes than the client (`D:`, `C:`, `CR:`, `CS:`,
//! `A:`), so the client's namespace handling is what is tested.

#![allow(clippy::format_push_string)] // test-only XML building

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::DavKind;

pub(crate) const USER: &str = "ada@example.org";
pub(crate) const PASSWORD: &str = "correct horse";
pub(crate) const PRINCIPAL: &str = "/SOGo/dav/ada@example.org/";
pub(crate) const CALENDAR_HOME: &str = "/SOGo/dav/ada@example.org/Calendar/";
pub(crate) const CONTACTS_HOME: &str = "/SOGo/dav/ada@example.org/Contacts/";
/// The `schedule-outbox-URL` the principal names (RFC 6638), as `SOGo`'s
/// shape is assumed to be (untested on a real one).
pub(crate) const OUTBOX: &str = "/SOGo/dav/ada@example.org/Calendar/personal/outbox/";

/// What the well-known address does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WellKnown {
    /// `301` to this `Location`.
    Redirect(String),
    /// `404`.
    NotFound,
    /// Answers like the DAV root.
    Root,
}

/// A canned answer.
#[derive(Debug, Clone, Default)]
pub(crate) struct Canned {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Wait this long before the head.
    pub delay: Option<Duration>,
    /// Send the body one byte at a time with this pause.
    pub trickle: Option<Duration>,
    /// No `Content-Length`: the body ends when the connection closes.
    pub no_length: bool,
    /// Announce this `Content-Length` instead of the real one (then close).
    pub declared_length: Option<u64>,
    /// Close the connection without any answer (after `delay`).
    pub hang_up: bool,
}

impl Canned {
    pub fn status(status: u16) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }

    /// No answer at all: the connection closes (nothing done).
    pub fn hang_up() -> Self {
        Self {
            hang_up: true,
            ..Self::default()
        }
    }

    pub fn xml(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![(
                "Content-Type".into(),
                "application/xml; charset=utf-8".into(),
            )],
            body: body.into(),
            ..Self::default()
        }
    }

    pub fn redirect(location: &str) -> Self {
        Self {
            status: 301,
            headers: vec![("Location".into(), location.into())],
            ..Self::default()
        }
    }
}

/// One request as the fake saw it.
#[derive(Debug, Clone)]
pub(crate) struct Logged {
    pub method: String,
    pub path: String,
    pub authorization: Option<String>,
    pub depth: Option<String>,
    pub body: String,
    /// `If-Match` and `If-None-Match` of a change.
    pub if_match: Option<String>,
    pub if_none_match: Option<String>,
    /// `Schedule-Reply` of a delete (RFC 6638).
    pub schedule_reply: Option<String>,
    /// `Destination` and `Overwrite` of a `MOVE`.
    pub destination: Option<String>,
    pub overwrite: Option<String>,
    /// `Content-Type` of a request with a body.
    pub content_type: Option<String>,
}

/// One calendar or address book.
#[derive(Debug, Clone)]
pub(crate) struct FakeCollection {
    pub kind: DavKind,
    /// Its path (with a trailing slash).
    pub path: String,
    pub name: String,
    pub color: Option<String>,
    /// Item name → (version it was last changed in, body).
    pub items: BTreeMap<String, (u64, Vec<u8>)>,
    /// Item name → version it was deleted in.
    pub deleted: BTreeMap<String, u64>,
    pub version: u64,
    /// Raw `<D:response>` elements added to its listings.
    pub extra_members: Vec<String>,
    /// Only `read` in the privileges.
    pub read_only: bool,
    /// Its `DAV:owner` principal, when given (another's: shared).
    pub owner: Option<String>,
}

impl FakeCollection {
    pub fn token(&self) -> String {
        format!("http://example.org/ns/sync/{}", self.version)
    }

    pub fn ctag(&self) -> String {
        format!("ctag-{}", self.version)
    }

    pub fn etag(version: u64) -> String {
        format!("\"e{version}\"")
    }
}

/// The fake's state, shared with the test.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct DavState {
    pub user: String,
    pub password: String,
    pub well_known: WellKnown,
    /// `/`SOGo`/dav/` answers (else `404`).
    pub sogo: bool,
    pub collections: Vec<FakeCollection>,
    /// Raw `<D:response>` elements added to the home listings.
    pub extra_home_members: Vec<String>,
    /// `sync-collection` and `sync-token` offered.
    pub sync_tokens: bool,
    /// `getctag` offered.
    pub ctags: bool,
    /// The multigets offered (else `501`).
    pub multiget: bool,
    /// Every non-empty sync token is refused (`403` `valid-sync-token`).
    pub expire_tokens: bool,
    /// The hrefs asked per multiget.
    pub multiget_sizes: Vec<usize>,
    /// `sync-collection` answers at most this many changes, then `507`.
    pub sync_page: Option<usize>,
    pub canned: HashMap<(String, String), Canned>,
    pub log: Vec<Logged>,
    /// TCP connections accepted.
    pub connections: usize,
    /// `PUT` answers with the new `ETag` (else without one).
    pub put_etag: bool,
    /// `MOVE` is answered with this status and does nothing (a server that
    /// does not move items between collections); `None`: moved.
    pub refuse_move: Option<u16>,
    /// Right after the next successful `PUT`, the item is changed again to
    /// this body (someone else's change landing at once).
    pub after_put: Option<Vec<u8>>,
    /// A `PUT` whose `Content-Type` starts with the text is answered with
    /// the status (a server that does not take that format).
    pub refuse_type: Option<(String, u16)>,
    /// (method, path) whose next request is applied as usual, but answered
    /// `503` instead (an answer lost after the server made the change).
    pub lose_answer: Vec<(String, String)>,
    /// The principal names [`OUTBOX`] (else no `schedule-outbox-URL`).
    pub schedule_outbox: bool,
    /// Busy times the outbox answers: address (lower case) → the lines of
    /// its `VFREEBUSY` (`FREEBUSY` lines and anything else a test puts
    /// there). An address not here is answered `3.7` (unknown).
    pub free_busy: BTreeMap<String, String>,
    /// A `POST` to the outbox is answered with this status (no body).
    pub refuse_free_busy: Option<u16>,
}

impl Default for DavState {
    fn default() -> Self {
        Self {
            user: USER.into(),
            password: PASSWORD.into(),
            well_known: WellKnown::Redirect("/SOGo/dav/".into()),
            sogo: true,
            collections: Vec::new(),
            extra_home_members: Vec::new(),
            sync_tokens: true,
            ctags: true,
            multiget: true,
            expire_tokens: false,
            multiget_sizes: Vec::new(),
            sync_page: None,
            canned: HashMap::new(),
            log: Vec::new(),
            connections: 0,
            put_etag: true,
            refuse_move: None,
            after_put: None,
            refuse_type: None,
            lose_answer: Vec::new(),
            schedule_outbox: true,
            free_busy: BTreeMap::new(),
            refuse_free_busy: None,
        }
    }
}

impl DavState {
    fn collection(&mut self, path: &str) -> Option<&mut FakeCollection> {
        self.collections.iter_mut().find(|c| c.path == path)
    }
}

/// A running fake; stops when dropped.
pub(crate) struct FakeDav {
    pub port: u16,
    state: Arc<Mutex<DavState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeDav {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeDav {
    /// Starts it over TLS with `tls` (or plain HTTP with `None`).
    pub async fn start(tls: Option<Arc<rustls::ServerConfig>>, state: DavState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(state));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                shared.lock().unwrap().connections += 1;
                let state = shared.clone();
                let tls = tls.clone();
                tokio::spawn(async move {
                    match tls {
                        Some(config) => {
                            if let Ok(stream) = TlsAcceptor::from(config).accept(tcp).await {
                                serve(stream, state, port).await;
                            }
                        }
                        None => serve(tcp, state, port).await,
                    }
                });
            }
        });
        Self { port, state, task }
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut DavState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    pub fn log(&self) -> Vec<Logged> {
        self.with(|s| s.log.clone())
    }

    pub fn clear_log(&self) {
        self.with(|s| s.log.clear());
    }

    /// Adds a collection of `kind` named `slug` in the home.
    pub fn add_collection(&self, kind: DavKind, slug: &str, name: &str) -> String {
        let home = match kind {
            DavKind::Calendar => CALENDAR_HOME,
            DavKind::Contacts => CONTACTS_HOME,
        };
        let path = format!("{home}{slug}/");
        self.with(|s| {
            s.collections.push(FakeCollection {
                kind,
                path: path.clone(),
                name: name.into(),
                color: (kind == DavKind::Calendar).then(|| "#3366CCFF".into()),
                items: BTreeMap::new(),
                deleted: BTreeMap::new(),
                version: 1,
                extra_members: Vec::new(),
                read_only: false,
                owner: None,
            });
        });
        path
    }

    /// Adds or changes item `name` of the collection at `path`.
    pub fn put_item(&self, path: &str, name: &str, body: &[u8]) {
        self.with(|s| {
            let c = s.collection(path).unwrap();
            c.version += 1;
            let v = c.version;
            c.deleted.remove(name);
            c.items.insert(name.into(), (v, body.to_vec()));
        });
    }

    /// Deletes item `name`.
    pub fn delete_item(&self, path: &str, name: &str) {
        self.with(|s| {
            let c = s.collection(path).unwrap();
            c.version += 1;
            let v = c.version;
            c.items.remove(name);
            c.deleted.insert(name.into(), v);
        });
    }

    pub fn canned(&self, method: &str, path: &str, answer: Canned) {
        self.with(|s| {
            s.canned
                .insert((method.to_owned(), path.to_owned()), answer);
        });
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn read_request<S: AsyncRead + Unpin>(stream: &mut S, buf: &mut Vec<u8>) -> Option<Request> {
    loop {
        // Not HTTP (a TLS hello on the plain fake): answered with 400.
        if buf.first().is_some_and(|b| !b.is_ascii_uppercase()) {
            return Some(Request {
                method: "BAD".into(),
                path: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            });
        }
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let mut lines = head.split("\r\n");
            let mut first = lines.next()?.split(' ');
            let method = first.next()?.to_owned();
            let path = first.next()?.to_owned();
            let headers: Vec<(String, String)> = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
                .collect();
            let length: usize = headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.parse().ok())
                .unwrap_or(0);
            let start = end + 4;
            while buf.len() < start + length {
                let mut chunk = [0u8; 8192];
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let body = buf[start..start + length].to_vec();
            buf.drain(..start + length);
            return Some(Request {
                method,
                path,
                headers,
                body,
            });
        }
        let mut chunk = [0u8; 8192];
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    state: Arc<Mutex<DavState>>,
    port: u16,
) {
    let mut buf = Vec::new();
    while let Some(request) = read_request(&mut stream, &mut buf).await {
        let answer = answer(&state, &request, port);
        if let Some(delay) = answer.delay {
            tokio::time::sleep(delay).await;
        }
        if answer.hang_up {
            return;
        }
        let reason = match answer.status {
            200 => "OK",
            207 => "Multi-Status",
            301 => "Moved Permanently",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Status",
        };
        let mut head = format!("HTTP/1.1 {} {reason}\r\n", answer.status);
        for (name, value) in &answer.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        let close = answer.no_length || answer.declared_length.is_some();
        if !answer.no_length {
            let length = answer.declared_length.unwrap_or(answer.body.len() as u64);
            head.push_str(&format!("Content-Length: {length}\r\n"));
        }
        if close {
            head.push_str("Connection: close\r\n");
        }
        head.push_str("\r\n");
        if stream.write_all(head.as_bytes()).await.is_err() {
            return;
        }
        match answer.trickle {
            Some(pause) => {
                for byte in &answer.body {
                    if stream.write_all(&[*byte]).await.is_err() {
                        return;
                    }
                    let _ = stream.flush().await;
                    tokio::time::sleep(pause).await;
                }
            }
            None => {
                if stream.write_all(&answer.body).await.is_err() {
                    return;
                }
            }
        }
        let _ = stream.flush().await;
        if close {
            let _ = stream.shutdown().await;
            return;
        }
    }
}

#[allow(clippy::too_many_lines)] // one branch per method the fake answers
fn answer(state: &Arc<Mutex<DavState>>, request: &Request, port: u16) -> Canned {
    if request.method == "BAD" {
        return Canned {
            status: 400,
            no_length: true,
            ..Canned::default()
        };
    }
    let mut s = state.lock().unwrap();
    s.log.push(Logged {
        method: request.method.clone(),
        path: request.path.clone(),
        authorization: request.header("authorization").map(str::to_owned),
        depth: request.header("depth").map(str::to_owned),
        body: String::from_utf8_lossy(&request.body).into_owned(),
        if_match: request.header("if-match").map(str::to_owned),
        if_none_match: request.header("if-none-match").map(str::to_owned),
        schedule_reply: request.header("schedule-reply").map(str::to_owned),
        destination: request.header("destination").map(str::to_owned),
        overwrite: request.header("overwrite").map(str::to_owned),
        content_type: request.header("content-type").map(str::to_owned),
    });
    if let Some(canned) = s
        .canned
        .get(&(request.method.clone(), request.path.clone()))
    {
        return canned.clone();
    }
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", s.user, s.password))
    );
    if request.header("authorization") != Some(expected.as_str()) {
        return Canned {
            status: 401,
            headers: vec![("WWW-Authenticate".into(), "Basic realm=\"SOGo\"".into())],
            body: b"<html>sign in</html>".to_vec(),
            ..Canned::default()
        };
    }
    let path = request.path.as_str();
    let body = String::from_utf8_lossy(&request.body).into_owned();
    match (request.method.as_str(), path) {
        ("PROPFIND", "/.well-known/caldav" | "/.well-known/carddav") => {
            match s.well_known.clone() {
                WellKnown::Redirect(to) => {
                    Canned::redirect(&to.replace("{port}", &port.to_string()))
                }
                WellKnown::NotFound => Canned::status(404),
                WellKnown::Root => root(),
            }
        }
        ("PROPFIND", "/SOGo/dav/") if s.sogo => root(),
        ("PROPFIND", PRINCIPAL) => principal(s.schedule_outbox),
        ("POST", OUTBOX) => free_busy(&s, &body),
        ("PROPFIND", CALENDAR_HOME) => home(&s, DavKind::Calendar),
        ("PROPFIND", CONTACTS_HOME) => home(&s, DavKind::Contacts),
        ("PROPFIND", _) => match s.collections.iter().find(|c| c.path == path) {
            Some(c) if request.header("depth") == Some("0") => collection_props(&s, c),
            Some(c) => listing(c),
            None => Canned::status(404),
        },
        ("REPORT", _) => {
            let Some(c) = s.collections.iter().find(|c| c.path == path).cloned() else {
                return Canned::status(404);
            };
            if body.contains("sync-collection") {
                sync_collection(&s, &c, &body)
            } else if body.contains("calendar-query") && body.contains("name=\"UID\"") {
                uid_query(&c, &body)
            } else if body.contains("multiget") {
                if !s.multiget {
                    return Canned::status(501);
                }
                let hrefs = hrefs(&body);
                s.multiget_sizes.push(hrefs.len());
                multiget(&c, &hrefs)
            } else {
                listing(&c)
            }
        }
        ("GET", _) => {
            let found = s.collections.iter().find_map(|c| {
                let name = path.strip_prefix(c.path.as_str())?;
                c.items.get(name).map(|(v, b)| (*v, b.clone()))
            });
            match found {
                Some((version, body)) => Canned {
                    status: 200,
                    headers: vec![("ETag".into(), FakeCollection::etag(version))],
                    body,
                    ..Canned::default()
                },
                None => Canned::status(404),
            }
        }
        ("PUT" | "DELETE", _) => {
            let applied = if request.method == "PUT" {
                put(&mut s, request)
            } else {
                delete(&mut s, request)
            };
            let key = (request.method.clone(), request.path.clone());
            if let Some(at) = s.lose_answer.iter().position(|k| *k == key) {
                s.lose_answer.remove(at);
                return Canned::status(503);
            }
            applied
        }
        ("MOVE", _) => move_item(&mut s, request),
        _ => Canned::status(405),
    }
}

/// `MOVE` of an item to another collection, under `If-Match` and
/// `Overwrite: F` (`412` when either fails), as `SOGo` is assumed to do it
/// (untested on a real one); `refuse_move` answers that status instead.
fn move_item(s: &mut DavState, request: &Request) -> Canned {
    if let Some(status) = s.refuse_move {
        return Canned::status(status);
    }
    let Some((from, name)) = item_of(s, &request.path) else {
        return Canned::status(404);
    };
    // The destination is an absolute address on this server.
    let Some(to_path) = request
        .header("destination")
        .and_then(|d| d.split_once("://"))
        .and_then(|(_, rest)| rest.find('/').map(|at| rest[at..].to_owned()))
    else {
        return Canned::status(400);
    };
    let Some((to, to_name)) = item_of(s, &to_path) else {
        return Canned::status(409);
    };
    if s.collections[from].read_only || s.collections[to].read_only {
        return Canned::status(403);
    }
    let Some((version, body)) = s.collections[from].items.get(&name).cloned() else {
        return Canned::status(404);
    };
    if let Some(wanted) = request.header("if-match") {
        if FakeCollection::etag(version) != wanted {
            return Canned::status(412);
        }
    }
    let exists = s.collections[to].items.contains_key(&to_name);
    if exists && request.header("overwrite") != Some("T") {
        return Canned::status(412);
    }
    let source = &mut s.collections[from];
    source.version += 1;
    let v = source.version;
    source.items.remove(&name);
    source.deleted.insert(name, v);
    let target = &mut s.collections[to];
    target.version += 1;
    let v = target.version;
    target.deleted.remove(&to_name);
    target.items.insert(to_name, (v, body));
    Canned::status(if exists { 204 } else { 201 })
}

/// The collection and item name of an item path.
fn item_of(s: &DavState, path: &str) -> Option<(usize, String)> {
    s.collections.iter().enumerate().find_map(|(i, c)| {
        let name = path.strip_prefix(c.path.as_str())?;
        (!name.is_empty() && !name.contains('/')).then(|| (i, name.to_owned()))
    })
}

/// `PUT` of an item, under `If-Match` / `If-None-Match: *` as the server
/// checks them (`412` when they fail); `403` in a read-only collection.
fn put(s: &mut DavState, request: &Request) -> Canned {
    let Some((at, name)) = item_of(s, &request.path) else {
        return Canned::status(404);
    };
    if let Some((prefix, status)) = &s.refuse_type {
        if request
            .header("content-type")
            .is_some_and(|t| t.starts_with(prefix.as_str()))
        {
            return Canned::status(*status);
        }
    }
    let with_etag = s.put_etag;
    let after = s.after_put.clone();
    let c = &mut s.collections[at];
    if c.read_only {
        return Canned::status(403);
    }
    let current = c.items.get(&name).map(|(v, _)| FakeCollection::etag(*v));
    if request.header("if-none-match") == Some("*") && current.is_some() {
        return Canned::status(412);
    }
    if let Some(wanted) = request.header("if-match") {
        if current.as_deref() != Some(wanted) {
            return Canned::status(412);
        }
    }
    let created = current.is_none();
    c.version += 1;
    let v = c.version;
    c.deleted.remove(&name);
    c.items.insert(name.clone(), (v, request.body.clone()));
    if let Some(after) = after {
        c.version += 1;
        let later = c.version;
        c.items.insert(name, (later, after));
        s.after_put = None;
    }
    Canned {
        status: if created { 201 } else { 204 },
        headers: if with_etag {
            vec![("ETag".into(), FakeCollection::etag(v))]
        } else {
            Vec::new()
        },
        ..Canned::default()
    }
}

/// `DELETE` of an item under `If-Match`.
fn delete(s: &mut DavState, request: &Request) -> Canned {
    let Some((at, name)) = item_of(s, &request.path) else {
        return Canned::status(404);
    };
    let c = &mut s.collections[at];
    if c.read_only {
        return Canned::status(403);
    }
    let Some(current) = c.items.get(&name).map(|(v, _)| FakeCollection::etag(*v)) else {
        return Canned::status(404);
    };
    if let Some(wanted) = request.header("if-match") {
        if current != wanted {
            return Canned::status(412);
        }
    }
    c.version += 1;
    let v = c.version;
    c.items.remove(&name);
    c.deleted.insert(name, v);
    Canned::status(204)
}

fn multistatus(responses: &str, extra: &str) -> Canned {
    Canned::xml(
        207,
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\" \
             xmlns:C=\"urn:ietf:params:xml:ns:caldav\" \
             xmlns:CR=\"urn:ietf:params:xml:ns:carddav\" \
             xmlns:CS=\"http://calendarserver.org/ns/\" \
             xmlns:A=\"http://apple.com/ns/ical/\">{responses}{extra}</D:multistatus>"
        ),
    )
}

fn ok(href: &str, props: &str) -> String {
    format!(
        "<D:response><D:href>{href}</D:href><D:propstat><D:prop>{props}</D:prop>\
         <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
    )
}

fn root() -> Canned {
    multistatus(
        &ok(
            "/SOGo/dav/",
            &format!(
                "<D:current-user-principal><D:href>{PRINCIPAL}</D:href></D:current-user-principal>\
                 <D:resourcetype><D:collection/></D:resourcetype>"
            ),
        ),
        "",
    )
}

fn principal(outbox: bool) -> Canned {
    let outbox = if outbox {
        format!("<C:schedule-outbox-URL><D:href>{OUTBOX}</D:href></C:schedule-outbox-URL>")
    } else {
        String::new()
    };
    multistatus(
        &ok(
            PRINCIPAL,
            &format!(
                "<C:calendar-home-set><D:href>{CALENDAR_HOME}</D:href></C:calendar-home-set>\
                 <CR:addressbook-home-set><D:href>{CONTACTS_HOME}</D:href></CR:addressbook-home-set>\
                 {outbox}"
            ),
        ),
        "",
    )
}

/// A free/busy question to the outbox (RFC 6638 5): a schedule response
/// with one answer per `ATTENDEE` asked, from [`DavState::free_busy`].
fn free_busy(s: &DavState, body: &str) -> Canned {
    if let Some(status) = s.refuse_free_busy {
        return Canned::status(status);
    }
    let unfolded = body.replace("\r\n ", "");
    let mut out = String::new();
    for line in unfolded.split("\r\n") {
        let Some(address) = line.strip_prefix("ATTENDEE:mailto:") else {
            continue;
        };
        let answer = match s.free_busy.get(&address.to_lowercase()) {
            Some(lines) => format!(
                "<C:request-status>2.0;Success</C:request-status><C:calendar-data>{}</C:calendar-data>",
                escape(&format!(
                    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//fake//EN\r\nMETHOD:REPLY\r\n\
                     BEGIN:VFREEBUSY\r\nUID:fb\r\nORGANIZER:mailto:{USER}\r\n\
                     ATTENDEE:mailto:{address}\r\n{lines}END:VFREEBUSY\r\nEND:VCALENDAR\r\n"
                ))
            ),
            None => "<C:request-status>3.7;Invalid calendar user</C:request-status>".to_owned(),
        };
        out.push_str(&format!(
            "<C:response><C:recipient><D:href>mailto:{}</D:href></C:recipient>{answer}</C:response>",
            escape(address)
        ));
    }
    Canned::xml(
        200,
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<C:schedule-response xmlns:D=\"DAV:\" \
             xmlns:C=\"urn:ietf:params:xml:ns:caldav\">{out}</C:schedule-response>"
        ),
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn home(s: &DavState, kind: DavKind) -> Canned {
    let home = match kind {
        DavKind::Calendar => CALENDAR_HOME,
        DavKind::Contacts => CONTACTS_HOME,
    };
    let mut out = ok(home, "<D:resourcetype><D:collection/></D:resourcetype>");
    for c in s.collections.iter().filter(|c| c.kind == kind) {
        let kind_type = match kind {
            DavKind::Calendar => "<C:calendar/>",
            DavKind::Contacts => "<CR:addressbook/>",
        };
        let mut props = format!(
            "<D:resourcetype><D:collection/>{kind_type}</D:resourcetype>\
             <D:displayname>{}</D:displayname>",
            escape(&c.name)
        );
        if let Some(color) = &c.color {
            props.push_str(&format!("<A:calendar-color>{color}</A:calendar-color>"));
        }
        if kind == DavKind::Calendar {
            props.push_str(
                "<C:supported-calendar-component-set><C:comp name=\"VEVENT\"/>\
                 <C:comp name=\"vtodo\"/></C:supported-calendar-component-set>",
            );
        }
        if s.ctags {
            props.push_str(&format!("<CS:getctag>{}</CS:getctag>", c.ctag()));
        }
        if s.sync_tokens {
            props.push_str(&format!("<D:sync-token>{}</D:sync-token>", c.token()));
        }
        props.push_str(if c.read_only {
            "<D:current-user-privilege-set><D:privilege><D:read/></D:privilege>\
             </D:current-user-privilege-set>"
        } else {
            "<D:current-user-privilege-set><D:privilege><D:read/></D:privilege>\
             <D:privilege><D:write/></D:privilege></D:current-user-privilege-set>"
        });
        if let Some(owner) = &c.owner {
            props.push_str(&format!("<D:owner><D:href>{owner}</D:href></D:owner>"));
        }
        out.push_str(&ok(&c.path, &props));
    }
    multistatus(&out, &s.extra_home_members.concat())
}

fn collection_props(s: &DavState, c: &FakeCollection) -> Canned {
    let mut props = String::new();
    if s.ctags {
        props.push_str(&format!("<CS:getctag>{}</CS:getctag>", c.ctag()));
    }
    if s.sync_tokens {
        props.push_str(&format!("<D:sync-token>{}</D:sync-token>", c.token()));
    }
    multistatus(&ok(&c.path, &props), "")
}

fn listing(c: &FakeCollection) -> Canned {
    let mut out = ok(&c.path, "<D:resourcetype><D:collection/></D:resourcetype>");
    for (name, (version, _)) in &c.items {
        out.push_str(&ok(
            &format!("{}{name}", c.path),
            &format!(
                "<D:getetag>{}</D:getetag><D:resourcetype/>",
                escape(&FakeCollection::etag(*version))
            ),
        ));
    }
    multistatus(&out, &c.extra_members.concat())
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(close) else {
            break;
        };
        out.push(&after[..end]);
        rest = &after[end + close.len()..];
    }
    out
}

/// The `href`s of a request body, whatever its prefix for `DAV:` (the
/// client uses `d:`).
fn hrefs(body: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find("href>") {
        let tag_start = rest[..at].rfind('<');
        let after = &rest[at + "href>".len()..];
        // An opening tag (`<d:href>`), not a closing one.
        if tag_start.is_some_and(|s| !rest[s + 1..].starts_with('/')) {
            if let Some(end) = after.find("</") {
                found.push(&after[..end]);
            }
        }
        rest = after;
    }
    found
        .into_iter()
        .map(|h| {
            h.replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
        })
        .collect()
}

fn sync_collection(s: &DavState, c: &FakeCollection, body: &str) -> Canned {
    if !s.sync_tokens {
        return Canned::status(501);
    }
    let token = between(body, "sync-token>", "</")
        .first()
        .map_or_else(String::new, |t| t.trim().to_owned());
    let since = if token.is_empty() {
        None
    } else {
        let known = token
            .strip_prefix("http://example.org/ns/sync/")
            .and_then(|v| v.parse::<u64>().ok());
        match known {
            Some(v) if !s.expire_tokens && v <= c.version => Some(v),
            _ => return Canned::xml(
                403,
                "<?xml version=\"1.0\"?><D:error xmlns:D=\"DAV:\"><D:valid-sync-token/></D:error>",
            ),
        }
    };
    // Every change since the token, in the order made.
    let mut changes: Vec<(u64, String)> = Vec::new();
    for (name, (version, _)) in &c.items {
        if since.is_none_or(|v| *version > v) {
            changes.push((
                *version,
                ok(
                    &format!("{}{name}", c.path),
                    &format!(
                        "<D:getetag>{}</D:getetag>",
                        escape(&FakeCollection::etag(*version))
                    ),
                ),
            ));
        }
    }
    if let Some(since) = since {
        for (name, version) in &c.deleted {
            if *version > since {
                changes.push((
                    *version,
                    format!(
                        "<D:response><D:href>{}{name}</D:href>\
                         <D:status>HTTP/1.1 404 Not Found</D:status></D:response>",
                        c.path
                    ),
                ));
            }
        }
    }
    changes.sort_by_key(|(v, _)| *v);
    // Cut short (`507` on the collection) after `sync_page` changes, with
    // the token of the last change sent.
    let mut token = c.token();
    let mut truncated = String::new();
    if let Some(page) = s.sync_page {
        if changes.len() > page {
            changes.truncate(page);
            let last = changes.last().map_or(since.unwrap_or(0), |(v, _)| *v);
            token = format!("http://example.org/ns/sync/{last}");
            truncated = format!(
                "<D:response><D:href>{}</D:href>\
                 <D:status>HTTP/1.1 507 Insufficient Storage</D:status></D:response>",
                c.path
            );
        }
    }
    let out: String = changes.into_iter().map(|(_, xml)| xml).collect();
    multistatus(
        &out,
        &format!(
            "{truncated}{}<D:sync-token>{token}</D:sync-token>",
            c.extra_members.concat(),
        ),
    )
}

/// A `calendar-query` for one `UID`: the members holding it, with their
/// data.
fn uid_query(c: &FakeCollection, body: &str) -> Canned {
    let uid = between(body, "text-match", "</")
        .first()
        .and_then(|t| t.split_once('>'))
        .map_or_else(String::new, |(_, v)| {
            v.replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
        });
    let hrefs: Vec<String> = c
        .items
        .iter()
        .filter(|(_, (_, b))| String::from_utf8_lossy(b).contains(&format!("UID:{uid}\r\n")))
        .map(|(name, _)| format!("{}{name}", c.path))
        .collect();
    multiget(c, &hrefs)
}

fn multiget(c: &FakeCollection, hrefs: &[String]) -> Canned {
    let data = match c.kind {
        DavKind::Calendar => "C:calendar-data",
        DavKind::Contacts => "CR:address-data",
    };
    let mut out = String::new();
    for href in hrefs {
        let item = href
            .strip_prefix(c.path.as_str())
            .and_then(|name| c.items.get(name));
        match item {
            Some((version, body)) => out.push_str(&ok(
                href,
                &format!(
                    "<D:getetag>{}</D:getetag><{data}>{}</{data}>",
                    escape(&FakeCollection::etag(*version)),
                    escape(&String::from_utf8_lossy(body))
                ),
            )),
            None => out.push_str(&format!(
                "<D:response><D:href>{href}</D:href>\
                 <D:status>HTTP/1.1 404 Not Found</D:status></D:response>"
            )),
        }
    }
    multistatus(&out, "")
}
