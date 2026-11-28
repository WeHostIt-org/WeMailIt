//! Discovery of an account's calendars or address books (RFC 6764, RFC 4791
//! section 6.2.1, RFC 6352 section 7.1.1), on the account's own mail host.
//!
//! For each of the well-known address and `SOGo`'s DAV root, in order:
//!
//! 1. `PROPFIND` (depth 0) for `current-user-principal`. `404`/`410`, a
//!    redirect elsewhere, or anything else that is not a usable answer is
//!    noted and the next address is tried. `401`/`403` (at any step) also
//!    moves on to the next address; the sign-in is reported refused only
//!    when no address found anything.
//! 2. `PROPFIND` (depth 0) of the principal for `calendar-home-set` or
//!    `addressbook-home-set` (at most [`super::MAX_HOMES`] homes).
//! 3. `PROPFIND` (depth 1) of each home: every member that is a calendar
//!    (`C:calendar`) or an address book (`CR:addressbook`), with its name,
//!    colour, ctag, sync-token, components and the person's privileges.
//!
//! Every `href` is resolved against the address that answered and must stay
//! on the mail host (principal, homes) and inside the home (collections).

use super::client::{DavRequest, DavSession};
use super::xml::{self, Element, Multistatus, Ns, PropName};
use super::{
    clean_text, colour, is_inside, opaque, path_key, same_path, DavKind, DavTried, DavTriedReason,
    MAX_COLLECTIONS, MAX_HOMES, MAX_LISTING_BYTES, MAX_NAME_CHARS, MAX_SMALL_BYTES,
    MAX_TOKEN_BYTES, SOGO_DAV_PATH,
};
use crate::error::{Error, Result};

/// A collection as discovery found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundCollection {
    /// Its path on the mail host (as resolved from the server's `href`).
    pub href: String,
    /// [`path_key`] of `href`.
    pub key: String,
    /// The path of the home it is in.
    pub home: String,
    pub display_name: Option<String>,
    pub color: Option<String>,
    pub ctag: Option<String>,
    pub sync_token: Option<String>,
    pub components: Vec<String>,
    pub read_only: bool,
    /// Someone else's, shared with the account: its `DAV:owner` (RFC 3744)
    /// is a principal other than the account's own. A collection that names
    /// no owner is taken as the account's own.
    pub shared: bool,
    /// The server offers `sync-collection` for it (a `sync-token`, or the
    /// report in `supported-report-set`).
    pub sync_supported: bool,
}

#[cfg(test)]
impl FoundCollection {
    /// A plain collection at `href` in `home` (tests that seed the store).
    pub(crate) fn for_tests(home: &str, href: &str) -> Self {
        Self {
            href: href.to_owned(),
            key: path_key(href),
            home: home.to_owned(),
            display_name: Some("Work".into()),
            color: None,
            ctag: None,
            sync_token: None,
            components: vec!["VEVENT".into()],
            read_only: false,
            shared: false,
            sync_supported: true,
        }
    }
}

/// What discovery found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Discovered {
    /// The home was found; its collections of the kind (possibly none) and
    /// how many listed members were ignored.
    Found {
        collections: Vec<FoundCollection>,
        skipped: u32,
    },
    /// No service on the mail host.
    NoneFound(Vec<DavTried>),
}

/// The properties asked of a home's members.
fn collection_props(kind: DavKind) -> Vec<PropName> {
    let mut props = vec![
        ("d", "resourcetype"),
        ("d", "displayname"),
        ("d", "sync-token"),
        ("d", "current-user-privilege-set"),
        ("d", "supported-report-set"),
        ("d", "owner"),
        ("cs", "getctag"),
    ];
    if kind == DavKind::Calendar {
        props.push(("ical", "calendar-color"));
        props.push(("c", "supported-calendar-component-set"));
    }
    props
}

/// Why one address gave nothing; `Err` only for the sign-in refusal and
/// failures that end discovery (transport, budget).
type Step<T> = std::result::Result<T, DavTriedReason>;

/// Discovers `kind` on the session's mail host. A refused sign-in at one
/// address still tries the next (a server may guard its well-known address
/// differently from `SOGo`'s DAV root); when no address finds anything and
/// one refused the sign-in, the outcome is the refusal.
pub(crate) async fn discover(session: &mut DavSession, kind: DavKind) -> Result<Discovered> {
    let mut tried = Vec::new();
    let mut refused = false;
    for path in [kind.well_known(), SOGO_DAV_PATH] {
        let shown = session.endpoint().shown(path);
        match from_root(session, kind, path).await {
            Ok(Ok(found)) => return Ok(found),
            Ok(Err(reason)) => {
                tracing::debug!(kind = kind.as_str(), ?reason, "DAV: nothing usable here");
                tried.push(DavTried { url: shown, reason });
            }
            Err(Error::AuthenticationFailed(_)) => {
                tracing::debug!(kind = kind.as_str(), "DAV: sign-in refused here");
                refused = true;
            }
            Err(e) => return Err(e),
        }
    }
    if refused {
        return Err(super::sign_in_refused());
    }
    Ok(Discovered::NoneFound(tried))
}

/// The status of an answer as a step: the sign-in refusal ends discovery.
fn usable(response: &super::client::DavResponse) -> Result<Step<()>> {
    if response.redirect_refused {
        return Ok(Err(DavTriedReason::RedirectRefused));
    }
    match response.status {
        207 => Ok(Ok(())),
        401 | 403 => Err(super::sign_in_refused()),
        404 | 410 => Ok(Err(DavTriedReason::NotFound)),
        _ => Ok(Err(DavTriedReason::NotDav)),
    }
}

/// Reads an answer as a multistatus; unreadable is [`DavTriedReason::NotDav`]
/// (a web page where a DAV service was expected).
fn read(body: &[u8]) -> Step<Multistatus> {
    xml::multistatus(body).map_err(|problem| {
        tracing::debug!(problem = problem.describe(), "DAV: unusable answer");
        DavTriedReason::NotDav
    })
}

#[allow(clippy::too_many_lines)] // the three steps of one address, kept together
async fn from_root(
    session: &mut DavSession,
    kind: DavKind,
    path: &str,
) -> Result<Step<Discovered>> {
    let url = session.endpoint().url(path)?;
    let body = xml::propfind(&[("d", "current-user-principal"), ("d", "resourcetype")]);
    let response = session
        .send(DavRequest::propfind(url, "0", body, MAX_SMALL_BYTES))
        .await?;
    if let Err(reason) = usable(&response)? {
        return Ok(Err(reason));
    }
    let multistatus = match read(&response.body) {
        Ok(m) => m,
        Err(reason) => return Ok(Err(reason)),
    };
    let principal = multistatus
        .responses
        .iter()
        .find_map(|r| r.prop(Ns::Dav, "current-user-principal"))
        .and_then(|p| p.child(Ns::Dav, "href"))
        .and_then(|href| session.endpoint().resolve(&response.url, href.trimmed()));
    let Some(principal) = principal else {
        return Ok(Err(DavTriedReason::NoPrincipal));
    };

    let home_set = match kind {
        DavKind::Calendar => ("c", "calendar-home-set"),
        DavKind::Contacts => ("card", "addressbook-home-set"),
    };
    let response = session
        .send(DavRequest::propfind(
            principal.clone(),
            "0",
            xml::propfind(&[home_set]),
            MAX_SMALL_BYTES,
        ))
        .await?;
    match usable(&response)? {
        Ok(()) => {}
        Err(DavTriedReason::RedirectRefused) => return Ok(Err(DavTriedReason::RedirectRefused)),
        Err(_) => return Ok(Err(DavTriedReason::NoHome)),
    }
    let Ok(multistatus) = read(&response.body) else {
        return Ok(Err(DavTriedReason::NoHome));
    };
    let ns = match kind {
        DavKind::Calendar => Ns::CalDav,
        DavKind::Contacts => Ns::CardDav,
    };
    let mut homes: Vec<url::Url> = Vec::new();
    for entry in &multistatus.responses {
        let Some(set) = entry.prop(ns, home_set.1) else {
            continue;
        };
        for href in set.children_named(Ns::Dav, "href") {
            if let Some(home) = session.endpoint().resolve(&response.url, href.trimmed()) {
                let key = path_key(home.path());
                if homes.len() < MAX_HOMES
                    && !homes.iter().any(|h| same_path(&path_key(h.path()), &key))
                {
                    homes.push(home);
                }
            }
        }
    }
    if homes.is_empty() {
        return Ok(Err(DavTriedReason::NoHome));
    }

    let mut collections: Vec<FoundCollection> = Vec::new();
    let mut skipped = 0u32;
    for home in homes {
        let response = session
            .send(DavRequest::propfind(
                home.clone(),
                "1",
                xml::propfind(&collection_props(kind)),
                MAX_LISTING_BYTES,
            ))
            .await?;
        super::client::check_status("PROPFIND", &response, &[207])?;
        let answered = response.url;
        let multistatus = xml::multistatus_owned(response.body).await?;
        let home_key = path_key(home.path());
        for entry in &multistatus.responses {
            for href in &entry.hrefs {
                let Some(url) = session.endpoint().resolve(&answered, href) else {
                    skipped += 1;
                    continue;
                };
                let key = path_key(url.path());
                if same_path(&key, &home_key) {
                    continue;
                }
                let Some(mut found) = collection(kind, entry, url.path(), &key, home.path()) else {
                    continue;
                };
                // Someone else's: an owner that is not the account's own
                // principal.
                found.shared = entry
                    .prop(Ns::Dav, "owner")
                    .and_then(|o| o.child(Ns::Dav, "href"))
                    .and_then(|h| session.endpoint().resolve(&answered, h.trimmed()))
                    .is_some_and(|o| !same_path(&path_key(o.path()), &path_key(principal.path())));
                if !is_inside(&key, &home_key) {
                    skipped += 1;
                    continue;
                }
                if collections.iter().any(|c| same_path(&c.key, &key)) {
                    continue;
                }
                if collections.len() == MAX_COLLECTIONS {
                    skipped += 1;
                    continue;
                }
                collections.push(found);
            }
        }
    }
    Ok(Ok(Discovered::Found {
        collections,
        skipped,
    }))
}

/// A member of a home as a collection of `kind`, if it is one.
fn collection(
    kind: DavKind,
    entry: &xml::ResponseEntry,
    href: &str,
    key: &str,
    home: &str,
) -> Option<FoundCollection> {
    let types = entry.prop(Ns::Dav, "resourcetype")?;
    let is_kind = match kind {
        DavKind::Calendar => types.child(Ns::CalDav, "calendar").is_some(),
        DavKind::Contacts => types.child(Ns::CardDav, "addressbook").is_some(),
    };
    if !is_kind {
        return None;
    }
    let text = |ns: Ns, name: &str| entry.prop(ns, name).map(Element::trimmed);
    let sync_token = text(Ns::Dav, "sync-token").and_then(|t| opaque(t, MAX_TOKEN_BYTES));
    let reports_sync = entry
        .prop(Ns::Dav, "supported-report-set")
        .is_some_and(|set| {
            set.children_named(Ns::Dav, "supported-report").any(|s| {
                s.child(Ns::Dav, "report")
                    .is_some_and(|r| r.child(Ns::Dav, "sync-collection").is_some())
            })
        });
    let components = entry
        .prop(Ns::CalDav, "supported-calendar-component-set")
        .map_or_else(Vec::new, |set| {
            set.children_named(Ns::CalDav, "comp")
                .filter_map(|c| c.attr("name"))
                .filter_map(|n| opaque(n, 64))
                .map(|n| n.to_ascii_uppercase())
                .take(16)
                .collect()
        });
    Some(FoundCollection {
        href: href.to_owned(),
        key: key.to_owned(),
        home: home.to_owned(),
        display_name: text(Ns::Dav, "displayname").and_then(|t| clean_text(t, MAX_NAME_CHARS)),
        color: text(Ns::AppleIcal, "calendar-color").and_then(colour),
        ctag: text(Ns::CalServer, "getctag").and_then(|t| opaque(t, MAX_TOKEN_BYTES)),
        sync_supported: sync_token.is_some() || reports_sync,
        sync_token,
        components,
        read_only: read_only(entry),
        shared: false,
    })
}

/// Whether the person may not change the collection: its
/// `current-user-privilege-set` has none of `all`, `write`,
/// `write-content`. Not offered: `false` (the server decides at write time).
fn read_only(entry: &xml::ResponseEntry) -> bool {
    let Some(set) = entry.prop(Ns::Dav, "current-user-privilege-set") else {
        return false;
    };
    !set.children_named(Ns::Dav, "privilege").any(|p| {
        p.children.iter().any(|g| {
            g.ns == Ns::Dav && matches!(g.name.as_str(), "all" | "write" | "write-content")
        })
    })
}
