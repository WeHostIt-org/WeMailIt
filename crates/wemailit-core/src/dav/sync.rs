//! Sync primitives for one collection: one round of `sync-collection`
//! ([`sync_round`]), the ctag and `ETag` listing for servers without it
//! ([`etag_changes`]), and the changed items themselves ([`fetch`]), as
//! `(href, etag, raw bytes)` plus removed hrefs. The engine stores the items
//! batch by batch and each round's token once the round's changes are all
//! stored.
//!
//! Every member `href` is resolved against the address that answered and
//! must be on the mail host and inside the collection; others are ignored.
//! Large answers are parsed off the async workers
//! ([`xml::multistatus_owned`]).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use super::client::{check_status, refused, DavRequest, DavSession, ANSWER_TOO_LARGE};
use super::xml::{self, Ns};
use super::{
    is_inside, opaque, path_key, same_path, DavKind, DavSyncMethod, MAX_ETAG_BYTES, MAX_ITEM_BYTES,
    MAX_LISTING_BYTES, MAX_MULTIGET_BYTES, MAX_SMALL_BYTES, MAX_TOKEN_BYTES,
};
use crate::error::{Error, Result};

/// What changed since the stored state (the ctag and `ETag` listing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Changes {
    /// Paths of members to fetch (new, or with another `ETag`).
    pub changed: Vec<String>,
    /// Keys ([`path_key`]) of stored members that are gone.
    pub removed: Vec<String>,
    /// The ctag to store once the changes are stored.
    pub ctag: Option<String>,
    pub method: DavSyncMethod,
}

/// One fetched item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub href: String,
    pub key: String,
    pub etag: Option<String>,
    /// Exactly the bytes the server sent.
    pub body: Vec<u8>,
}

/// What one [`fetch`] brought.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Batch {
    pub items: Vec<Fetched>,
    /// Keys of members the server says are gone (`404`).
    pub gone: Vec<String>,
    /// Members the server left out of its answer.
    pub missing: u32,
    /// Members larger than [`MAX_ITEM_BYTES`].
    pub too_large: u32,
}

/// Members listed by the server: key → (path, `ETag`).
pub(crate) type Listed = BTreeMap<String, (String, Option<String>)>;

/// One answer of `sync-collection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoundListing {
    /// Members new or changed since the token asked from (all members for
    /// an empty token).
    pub listed: Listed,
    /// Keys of members removed since the token.
    pub removed: HashSet<String>,
    /// The token after this answer: safe to continue from once its changes
    /// are stored.
    pub token: String,
    /// The server cut the answer short (`507` on the collection): ask again
    /// from `token` for the rest.
    pub truncated: bool,
}

/// What one round of `sync-collection` gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Round {
    Listed(RoundListing),
    /// `DAV:valid-sync-token`: start again from an empty token.
    TokenRefused,
    /// The server has no `sync-collection` here.
    NotOffered,
}

/// The resolved, checked member `href` of a collection: its path and key.
/// `None` for the collection itself, or anything off the host or outside
/// the collection.
fn member(
    session: &DavSession,
    base: &url::Url,
    collection_key: &str,
    href: &str,
) -> Option<(String, String)> {
    let url = session.endpoint().resolve(base, href)?;
    let key = path_key(url.path());
    if !is_inside(&key, collection_key) {
        if !same_path(&key, collection_key) {
            tracing::debug!("DAV: a member outside the collection was ignored");
        }
        return None;
    }
    Some((url.path().to_owned(), key))
}

/// The members of one round to fetch (listed with an `ETag` other than the
/// stored one, or none) and the stored ones it removed.
pub(crate) fn round_changes(
    round: &RoundListing,
    known: &HashMap<String, Option<String>>,
) -> (Vec<String>, Vec<String>) {
    let changed = round
        .listed
        .iter()
        .filter(|(key, (_, etag))| match (known.get(*key), etag) {
            (Some(Some(stored)), Some(etag)) => stored != etag,
            _ => true,
        })
        .map(|(_, (path, _))| path.clone())
        .collect();
    let mut removed: Vec<String> = round
        .removed
        .iter()
        .filter(|k| known.contains_key(*k) && !round.listed.contains_key(*k))
        .cloned()
        .collect();
    removed.sort();
    (changed, removed)
}

/// One `sync-collection` request from `token` (empty for a full listing).
pub(crate) async fn sync_round(
    session: &mut DavSession,
    url: &url::Url,
    token: &str,
) -> Result<Round> {
    let collection_key = path_key(url.path());
    let mut response = session
        .send(DavRequest::report(
            url.clone(),
            "0",
            xml::sync_collection(token),
            MAX_LISTING_BYTES,
        ))
        .await?;
    match response.status {
        207 if !response.redirect_refused => {}
        401 => return Err(super::sign_in_refused()),
        403 | 409 if xml::names_precondition(&response.body, Ns::Dav, "valid-sync-token") => {
            return Ok(Round::TokenRefused)
        }
        // Without the precondition, a refused report: the listing finds out
        // whether the sign-in itself is refused.
        400 | 403 | 404 | 405 | 409 | 415 | 422 | 501 => return Ok(Round::NotOffered),
        _ => return Err(refused("REPORT", &response)),
    }
    let answered = response.url.clone();
    let multistatus = xml::multistatus_owned(std::mem::take(&mut response.body)).await?;
    let mut listed = Listed::new();
    let mut removed = HashSet::new();
    let mut truncated = false;
    for entry in &multistatus.responses {
        for href in &entry.hrefs {
            let Some(resolved) = session.endpoint().resolve(&answered, href) else {
                continue;
            };
            let key = path_key(resolved.path());
            if same_path(&key, &collection_key) {
                truncated |= entry.status == Some(507);
                continue;
            }
            let Some((path, key)) = member(session, &answered, &collection_key, href) else {
                continue;
            };
            if entry.status == Some(404) {
                listed.remove(&key);
                removed.insert(key);
            } else if entry.propstats.iter().any(|(s, _)| (200..300).contains(s)) {
                let etag = entry
                    .prop(Ns::Dav, "getetag")
                    .and_then(|e| opaque(e.trimmed(), MAX_ETAG_BYTES));
                removed.remove(&key);
                listed.insert(key, (path, etag));
            }
        }
    }
    let token = multistatus
        .sync_token
        .and_then(|t| opaque(&t, MAX_TOKEN_BYTES))
        .ok_or_else(|| Error::protocol("the DAV server's sync answer has no sync-token"))?;
    Ok(Round::Listed(RoundListing {
        listed,
        removed,
        token,
        truncated,
    }))
}

/// The changes of a collection without `sync-collection`: the ctag first
/// (unchanged, and no `token_refused`: nothing more is asked), then every
/// member's `ETag`; anything stored and not listed is gone.
pub(crate) async fn etag_changes(
    session: &mut DavSession,
    url: &url::Url,
    stored_ctag: Option<&str>,
    known: &HashMap<String, Option<String>>,
    token_refused: bool,
) -> Result<Changes> {
    let response = session
        .send(DavRequest::propfind(
            url.clone(),
            "0",
            xml::propfind(&[("cs", "getctag"), ("d", "sync-token")]),
            MAX_SMALL_BYTES,
        ))
        .await?;
    check_status("PROPFIND", &response, &[207])?;
    let multistatus = xml::multistatus(&response.body).map_err(Error::from)?;
    let ctag = multistatus
        .responses
        .iter()
        .find_map(|r| r.prop(Ns::CalServer, "getctag"))
        .and_then(|c| opaque(c.trimmed(), MAX_TOKEN_BYTES));
    if !token_refused && ctag.is_some() && ctag.as_deref() == stored_ctag {
        return Ok(Changes {
            changed: Vec::new(),
            removed: Vec::new(),
            ctag,
            method: DavSyncMethod::Unchanged,
        });
    }
    let listed = listing(session, url).await?;
    let mut removed: Vec<String> = known
        .keys()
        .filter(|k| !listed.contains_key(*k))
        .cloned()
        .collect();
    removed.sort();
    let changed = listed
        .into_iter()
        .filter(|(key, (_, etag))| match (known.get(key), etag) {
            (Some(Some(stored)), Some(etag)) => stored != etag,
            _ => true,
        })
        .map(|(_, (path, _))| path)
        .collect();
    Ok(Changes {
        changed,
        removed,
        ctag,
        method: DavSyncMethod::EtagListing,
    })
}

/// Every member and its `ETag` (`PROPFIND` depth 1). Sub-collections are left
/// out.
async fn listing(session: &mut DavSession, url: &url::Url) -> Result<Listed> {
    let response = session
        .send(DavRequest::propfind(
            url.clone(),
            "1",
            xml::propfind(&[("d", "getetag"), ("d", "resourcetype")]),
            MAX_LISTING_BYTES,
        ))
        .await?;
    check_status("PROPFIND", &response, &[207])?;
    let answered = response.url;
    let multistatus = xml::multistatus_owned(response.body).await?;
    let collection_key = path_key(url.path());
    let mut listed = Listed::new();
    for entry in &multistatus.responses {
        let is_collection = entry
            .prop(Ns::Dav, "resourcetype")
            .is_some_and(|t| t.child(Ns::Dav, "collection").is_some());
        if is_collection {
            continue;
        }
        for href in &entry.hrefs {
            if let Some((path, key)) = member(session, &answered, &collection_key, href) {
                let etag = entry
                    .prop(Ns::Dav, "getetag")
                    .and_then(|e| opaque(e.trimmed(), MAX_ETAG_BYTES));
                listed.insert(key, (path, etag));
            }
        }
    }
    Ok(listed)
}

/// The members with an event overlapping `[start, end)` (Unix seconds),
/// with their `ETags` (`calendar-query`): for reading a long calendar in
/// parts. Unused by the sync itself in round one.
#[allow(dead_code)]
pub(crate) async fn calendar_query(
    session: &mut DavSession,
    path: &str,
    start: i64,
    end: i64,
) -> Result<Vec<(String, Option<String>)>> {
    let url = session.endpoint().url(path)?;
    let body = xml::calendar_query(&xml::ical_utc(start), &xml::ical_utc(end));
    let response = session
        .send(DavRequest::report(
            url.clone(),
            "1",
            body,
            MAX_LISTING_BYTES,
        ))
        .await?;
    check_status("REPORT", &response, &[207])?;
    let answered = response.url;
    let multistatus = xml::multistatus_owned(response.body).await?;
    let collection_key = path_key(url.path());
    let mut found = Vec::new();
    for entry in &multistatus.responses {
        for href in &entry.hrefs {
            if let Some((path, _)) = member(session, &answered, &collection_key, href) {
                let etag = entry
                    .prop(Ns::Dav, "getetag")
                    .and_then(|e| opaque(e.trimmed(), MAX_ETAG_BYTES));
                found.push((path, etag));
            }
        }
    }
    Ok(found)
}

/// The members of the calendar at `path` holding an event with `UID` `uid`
/// (`calendar-query`, RFC 4791 7.8), with their data: at most `limit`, each
/// within [`MAX_ITEM_BYTES`]. A server without the report answers none.
pub(crate) async fn events_with_uid(
    session: &mut DavSession,
    path: &str,
    uid: &str,
    limit: usize,
) -> Result<Vec<Fetched>> {
    let url = session.endpoint().url(path)?;
    let response = session
        .send(DavRequest::report(
            url.clone(),
            "1",
            xml::uid_query(uid),
            MAX_MULTIGET_BYTES,
        ))
        .await?;
    match response.status {
        207 if !response.redirect_refused => {}
        401 | 403 => return Err(super::sign_in_refused()),
        400 | 405 | 415 | 422 | 501 => return Ok(Vec::new()),
        _ => return Err(refused("REPORT", &response)),
    }
    let answered = response.url;
    let collection_key = path_key(url.path());
    let multistatus = xml::multistatus_owned(response.body).await?;
    let mut out = Vec::new();
    for mut entry in multistatus.responses {
        if out.len() >= limit {
            break;
        }
        let Some((href, key)) = entry
            .hrefs
            .iter()
            .find_map(|h| member(session, &answered, &collection_key, h))
        else {
            continue;
        };
        if out.iter().any(|f: &Fetched| f.key == key) {
            continue;
        }
        let etag = entry
            .prop(Ns::Dav, "getetag")
            .and_then(|e| opaque(e.trimmed(), MAX_ETAG_BYTES));
        if let Some(data) = entry.take_prop(Ns::CalDav, "calendar-data") {
            if data.text.len() <= MAX_ITEM_BYTES {
                out.push(Fetched {
                    href,
                    key,
                    etag,
                    body: data.text.into_bytes(),
                });
            }
        }
    }
    Ok(out)
}

/// What one `multiget` gave.
enum Multi {
    Done(Batch),
    /// The answer was over [`MAX_MULTIGET_BYTES`].
    TooLarge,
    /// The server has no multiget here.
    NotOffered,
}

/// Fetches the members at `paths` (at most [`super::MULTIGET_BATCH`] at a
/// time is the caller's rule) with one `multiget`; an answer over
/// [`MAX_MULTIGET_BYTES`] is asked again in halves, and a single item still
/// over it by `GET` (within [`MAX_ITEM_BYTES`]); without multiget, one `GET`
/// each.
pub(crate) async fn fetch(
    session: &mut DavSession,
    kind: DavKind,
    collection: &str,
    paths: &[String],
) -> Result<Batch> {
    let url = session.endpoint().url(collection)?;
    let collection_key = path_key(url.path());
    let mut batch = Batch::default();
    let mut queue: VecDeque<Vec<String>> = VecDeque::from([paths.to_vec()]);
    while let Some(group) = queue.pop_front() {
        if group.is_empty() {
            continue;
        }
        match multiget(session, kind, &url, &collection_key, &group).await? {
            Multi::Done(done) => {
                batch.items.extend(done.items);
                batch.gone.extend(done.gone);
                batch.missing += done.missing;
                batch.too_large += done.too_large;
            }
            Multi::TooLarge if group.len() > 1 => {
                let half = group.len() / 2;
                queue.push_front(group[half..].to_vec());
                queue.push_front(group[..half].to_vec());
            }
            Multi::TooLarge | Multi::NotOffered => {
                for path in group {
                    get_one(session, kind, &url, &collection_key, &path, &mut batch).await?;
                }
            }
        }
    }
    Ok(batch)
}

async fn multiget(
    session: &mut DavSession,
    kind: DavKind,
    url: &url::Url,
    collection_key: &str,
    paths: &[String],
) -> Result<Multi> {
    let request = DavRequest::report(
        url.clone(),
        "1",
        xml::multiget(kind, paths),
        MAX_MULTIGET_BYTES,
    );
    let response = match session.send(request).await {
        Err(Error::TooMany(m)) if m == ANSWER_TOO_LARGE => return Ok(Multi::TooLarge),
        other => other?,
    };
    match response.status {
        207 if !response.redirect_refused => {}
        401 | 403 => return Err(super::sign_in_refused()),
        400 | 405 | 415 | 422 | 501 => return Ok(Multi::NotOffered),
        _ => return Err(refused("REPORT", &response)),
    }
    let answered = response.url;
    let multistatus = xml::multistatus_owned(response.body).await?;
    let (data_ns, data_name) = match kind {
        DavKind::Calendar => (Ns::CalDav, "calendar-data"),
        DavKind::Contacts => (Ns::CardDav, "address-data"),
    };
    let mut wanted: HashMap<String, String> =
        paths.iter().map(|p| (path_key(p), p.clone())).collect();
    let mut batch = Batch::default();
    for mut entry in multistatus.responses {
        // The first href asked for; an entry's data is used once.
        let Some((path, key)) = entry.hrefs.iter().find_map(|href| {
            member(session, &answered, collection_key, href)
                .filter(|(_, key)| wanted.contains_key(key))
        }) else {
            // Not asked for (or answered twice): ignored.
            continue;
        };
        wanted.remove(&key);
        let etag = entry
            .prop(Ns::Dav, "getetag")
            .and_then(|e| opaque(e.trimmed(), MAX_ETAG_BYTES));
        let gone_prop = entry.propstats.iter().any(|(s, _)| *s == 404);
        match entry.take_prop(data_ns, data_name) {
            _ if entry.status == Some(404) => batch.gone.push(key),
            None if gone_prop => batch.gone.push(key),
            None => batch.missing += 1,
            Some(data) if data.text.len() > MAX_ITEM_BYTES => batch.too_large += 1,
            Some(data) => batch.items.push(Fetched {
                href: path,
                key,
                etag,
                body: data.text.into_bytes(),
            }),
        }
    }
    batch.missing += u32::try_from(wanted.len()).unwrap_or(u32::MAX);
    Ok(Multi::Done(batch))
}

/// One member by `GET`.
async fn get_one(
    session: &mut DavSession,
    kind: DavKind,
    url: &url::Url,
    collection_key: &str,
    path: &str,
    batch: &mut Batch,
) -> Result<()> {
    let Some((path, key)) = member(session, url, collection_key, path) else {
        batch.missing += 1;
        return Ok(());
    };
    let accept = match kind {
        DavKind::Calendar => "text/calendar",
        // SOGo's own lists are `text/x-vlist` ([`crate::contacts::vcard`]).
        DavKind::Contacts => "text/vcard, text/x-vcard, text/x-vlist",
    };
    let item_url = session.endpoint().url(&path)?;
    let response = match session
        .send(DavRequest::get(item_url, accept, MAX_ITEM_BYTES))
        .await
    {
        Err(Error::TooMany(m)) if m == ANSWER_TOO_LARGE => {
            batch.too_large += 1;
            return Ok(());
        }
        other => other?,
    };
    match response.status {
        200 if !response.redirect_refused => batch.items.push(Fetched {
            href: path,
            key,
            etag: response.etag,
            body: response.body,
        }),
        404 | 410 => batch.gone.push(key),
        401 | 403 => return Err(super::sign_in_refused()),
        _ => batch.missing += 1,
    }
    Ok(())
}
