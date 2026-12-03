//! The CalDAV scheduling free/busy query (RFC 6638 section 5) on the
//! account's own mail host, for the Scheduling Assistant
//! ([`crate::calendar::freebusy`]).
//!
//! 1. `PROPFIND` (depth 0) for `current-user-principal` at the well-known
//!    address, then at `SOGo`'s DAV root (as discovery does).
//! 2. `PROPFIND` (depth 0) of the principal for `schedule-outbox-URL`, which
//!    must stay on the mail host.
//! 3. `POST` of the `VFREEBUSY` request to the outbox. A `POST` is never
//!    retried on a new connection and never redirected (a redirect is
//!    "not offered": nothing is sent elsewhere).
//!
//! Which of these a Mailcow (`SOGo`) server answers for other people is not
//! known yet; anything short of a schedule response is
//! [`Asked::NotOffered`].

use super::client::{DavRequest, DavSession, WRITE_REDIRECTED};
use super::xml::{self, Ns};
use super::{DavKind, MAX_SMALL_BYTES, SOGO_DAV_PATH};
use crate::error::{Error, Result};

/// What the outbox answered.
#[derive(Debug)]
pub(crate) enum Asked {
    /// A `2xx` answer: its body (a schedule response, read by the caller).
    Answered(Vec<u8>),
    /// The service does not answer busy-time questions.
    NotOffered,
}

/// The principal of the signed-in account, looked for as discovery does.
/// `Ok(None)` when no address names one.
async fn principal(session: &mut DavSession) -> Result<Option<url::Url>> {
    let mut refused = false;
    for path in [DavKind::Calendar.well_known(), SOGO_DAV_PATH] {
        let url = session.endpoint().url(path)?;
        let response = session
            .send(DavRequest::propfind(
                url,
                "0",
                xml::propfind(&[("d", "current-user-principal")]),
                MAX_SMALL_BYTES,
            ))
            .await?;
        if response.redirect_refused {
            continue;
        }
        match response.status {
            207 => {}
            401 | 403 => {
                refused = true;
                continue;
            }
            _ => continue,
        }
        let Ok(multistatus) = xml::multistatus(&response.body) else {
            continue;
        };
        let found = multistatus
            .responses
            .iter()
            .find_map(|r| r.prop(Ns::Dav, "current-user-principal"))
            .and_then(|p| p.child(Ns::Dav, "href"))
            .and_then(|href| session.endpoint().resolve(&response.url, href.trimmed()));
        if found.is_some() {
            return Ok(found);
        }
    }
    if refused {
        return Err(super::sign_in_refused());
    }
    Ok(None)
}

/// The account's `schedule-outbox-URL` (RFC 6638 2.1), on the mail host;
/// `Ok(None)` when the server names none.
pub(crate) async fn outbox(session: &mut DavSession) -> Result<Option<url::Url>> {
    let Some(principal) = principal(session).await? else {
        return Ok(None);
    };
    let response = session
        .send(DavRequest::propfind(
            principal,
            "0",
            xml::propfind(&[("c", "schedule-outbox-URL")]),
            MAX_SMALL_BYTES,
        ))
        .await?;
    if response.redirect_refused {
        return Ok(None);
    }
    match response.status {
        207 => {}
        401 => return Err(super::sign_in_refused()),
        _ => return Ok(None),
    }
    let Ok(multistatus) = xml::multistatus(&response.body) else {
        return Ok(None);
    };
    Ok(multistatus
        .responses
        .iter()
        .find_map(|r| r.prop(Ns::CalDav, "schedule-outbox-URL"))
        .and_then(|p| p.child(Ns::Dav, "href"))
        .and_then(|href| session.endpoint().resolve(&response.url, href.trimmed())))
}

/// `POST`s the free/busy request `body` to `outbox`.
///
/// # Errors
///
/// The sign-in refusal for `401`; transport failures as for every DAV
/// request; any answer other than `2xx`, `401`, `403`, `404`, `405`, `415`,
/// `501` or a redirect is [`super::client::refused`].
pub(crate) async fn ask(
    session: &mut DavSession,
    outbox: url::Url,
    body: Vec<u8>,
) -> Result<Asked> {
    let sent = session
        .send(DavRequest {
            method: "POST",
            url: outbox,
            depth: None,
            body: Some(body),
            content_type: Some("text/calendar; charset=utf-8"),
            accept: "application/xml, text/xml",
            condition: None,
            schedule_reply: None,
            destination: None,
            cap: MAX_SMALL_BYTES,
        })
        .await;
    let response = match sent {
        Ok(response) => response,
        // Never followed: nothing was sent to the other address.
        Err(Error::Protocol(text)) if text == WRITE_REDIRECTED => return Ok(Asked::NotOffered),
        Err(e) => return Err(e),
    };
    if response.redirect_refused {
        return Ok(Asked::NotOffered);
    }
    match response.status {
        200..=299 => Ok(Asked::Answered(response.body)),
        401 => Err(super::sign_in_refused()),
        403 | 404 | 405 | 415 | 501 => Ok(Asked::NotOffered),
        _ => Err(super::client::refused("POST", &response)),
    }
}
