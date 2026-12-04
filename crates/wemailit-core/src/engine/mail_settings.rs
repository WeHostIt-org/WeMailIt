//! Account setup from an email address
//! ([`OwnerHandle::lookup_mail_settings`](crate::OwnerHandle::lookup_mail_settings);
//! what is asked and accepted is in [`crate::autoconfig`]).
//!
//! The lookup makes the engine (the WeMailIt server for a web client, the
//! desktop app's own engine) fetch from a domain the person names, so it is
//! limited per person and in all:
//!
//! - one lookup per person at a time, and at most [`PERSON_LOOKUPS`] in
//!   [`PERSON_LOOKUP_WINDOW`], counted before anything is fetched (a
//!   refused attempt counts too); beyond, `busy` and nothing is asked;
//! - each lookup takes one of the engine's calendar-fetch slots
//!   ([`crate::calendar_feed::FETCHES_AT_ONCE`]), so lookups and calendar
//!   fetches together never pass that number;
//! - the addresses are those of the calendar fetcher: `https` on port 443,
//!   never a private, local, link-local, metadata or reserved address (also
//!   after a redirect), and the operator's deny list on the server.
//!
//! The log line has the outcome and the source only: never the address, the
//! domain is at debug level.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::Scope;
use crate::autoconfig::{lookup, lookup_address, MailSettingsLookup};
use crate::error::{Error, Result};
use crate::owner::OwnerId;

/// Most lookups one person starts within [`PERSON_LOOKUP_WINDOW`].
pub const PERSON_LOOKUPS: usize = 10;
/// The window [`PERSON_LOOKUPS`] is counted in.
pub const PERSON_LOOKUP_WINDOW: Duration = Duration::from_mins(10);

const BUSY_RUNNING: &str = "A lookup of mail settings is running already. Try again in a moment";
const BUSY_MANY: &str = "Too many lookups of mail settings in a short time. Try again in a few \
                         minutes, or enter the settings yourself";
const BUSY_ENGINE: &str = "Many addresses are being looked up at once. Try again in a moment";
const NOT_AN_ADDRESS: &str = "not an email address whose domain can be looked up";

/// The engine's limits on lookups ([`super::Inner::lookup_limits`]).
#[derive(Debug, Default)]
pub(crate) struct LookupLimits {
    /// Owners with a lookup running.
    running: Mutex<HashSet<OwnerId>>,
    /// When each owner started the lookups of the last
    /// [`PERSON_LOOKUP_WINDOW`].
    asked: Mutex<HashMap<OwnerId, VecDeque<Instant>>>,
}

impl LookupLimits {
    /// Counts one lookup `owner` asks for; `false` (nothing counted) at
    /// [`PERSON_LOOKUPS`] in the window.
    pub(crate) fn count(&self, owner: &OwnerId) -> bool {
        let Ok(mut all) = self.asked.lock() else {
            return false;
        };
        let now = Instant::now();
        all.retain(|_, times| {
            while times
                .front()
                .is_some_and(|t| now.duration_since(*t) >= PERSON_LOOKUP_WINDOW)
            {
                times.pop_front();
            }
            !times.is_empty()
        });
        let mine = all.entry(owner.clone()).or_default();
        if mine.len() >= PERSON_LOOKUPS {
            return false;
        }
        mine.push_back(now);
        true
    }

    /// `owner`'s turn, if they have no lookup running.
    fn turn<'a>(&'a self, owner: &OwnerId) -> Option<RunningLookup<'a>> {
        let mut running = self.running.lock().ok()?;
        running.insert(owner.clone()).then(|| RunningLookup {
            limits: self,
            owner: owner.clone(),
        })
    }
}

/// A person's running lookup, ended when dropped.
struct RunningLookup<'a> {
    limits: &'a LookupLimits,
    owner: OwnerId,
}

impl Drop for RunningLookup<'_> {
    fn drop(&mut self) {
        if let Ok(mut running) = self.limits.running.lock() {
            running.remove(&self.owner);
        }
    }
}

impl Scope {
    /// [`OwnerHandle::lookup_mail_settings`](crate::OwnerHandle::lookup_mail_settings).
    pub(crate) async fn lookup_mail_settings(&self, email: String) -> Result<MailSettingsLookup> {
        let address =
            lookup_address(&email).ok_or_else(|| Error::invalid_config("email", NOT_AN_ADDRESS))?;
        let limits = &self.inner().lookup_limits;
        let Some(_running) = limits.turn(&self.owner) else {
            return Err(Error::Busy(BUSY_RUNNING.into()));
        };
        // Counted before anything is fetched: a refused attempt counts too.
        if !limits.count(&self.owner) {
            return Err(Error::Busy(BUSY_MANY.into()));
        }
        let feeds = self.feeds();
        let Ok(_slot) = feeds.slot().await else {
            return Err(Error::Busy(BUSY_ENGINE.into()));
        };
        tracing::debug!(owner = %self.owner, domain = %address.domain, "mail settings lookup");
        let found = lookup(&feeds, &address).await;
        tracing::info!(
            owner = %self.owner,
            outcome = if found.found.is_some() { "found" } else { "not_found" },
            source = found.found.as_ref().map_or("", |s| s.source.as_str()),
            "mail settings looked up"
        );
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar_feed::tests::{fetcher, plain, Site};
    use crate::error::ErrorCode;
    use crate::imap::session::Connector;
    use crate::net::FixedDns;
    use crate::Engine;

    const FIRST: &str = "/mail/config-v1.1.xml?emailaddress=ada%40example.test";
    const FILE: &[u8] = b"<clientConfig><emailProvider>\
        <incomingServer type=\"imap\"><hostname>mail.example.test</hostname><port>993</port>\
        <socketType>SSL</socketType></incomingServer>\
        <outgoingServer type=\"smtp\"><hostname>mail.example.test</hostname><port>587</port>\
        <socketType>STARTTLS</socketType></outgoingServer></emailProvider></clientConfig>";

    #[test]
    fn a_person_looks_up_at_most_ten_times_in_ten_minutes_one_at_a_time() {
        let limits = LookupLimits::default();
        let ada = OwnerId::new("ada").unwrap();
        let ben = OwnerId::new("ben").unwrap();
        for _ in 0..PERSON_LOOKUPS {
            assert!(limits.count(&ada));
        }
        assert!(!limits.count(&ada));
        assert!(limits.count(&ben), "each person has their own");
        let turn = limits.turn(&ada).unwrap();
        assert!(limits.turn(&ada).is_none(), "one at a time");
        assert!(limits.turn(&ben).is_some());
        drop(turn);
        assert!(limits.turn(&ada).is_some(), "given back when it ends");
    }

    #[tokio::test]
    async fn the_engine_looks_up_for_a_person_within_their_budget() {
        let site = Site::start(vec![(FIRST, plain(FILE))]).await;
        let dns = FixedDns::new();
        dns.set("autoconfig.example.test", &["127.0.0.1".parse().unwrap()]);
        dns.set("example.test", &["127.0.0.1".parse().unwrap()]);
        let engine = Engine::with_connector(Connector::default());
        engine.set_feeds(fetcher(&dns, &site));
        let ada = engine.for_owner(OwnerId::new("ada").unwrap());

        // Not an address: refused before anything is counted or fetched.
        for bad in ["", "ada", "ada@localhost", "ada@10.0.0.1"] {
            let e = ada.lookup_mail_settings(bad.to_owned()).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput, "{bad:?}");
        }
        assert_eq!(site.heads(), Vec::<String>::new());

        let got = ada
            .lookup_mail_settings("ada@example.test".to_owned())
            .await
            .unwrap();
        let found = got.found.unwrap();
        assert_eq!(found.imap.host, "mail.example.test");
        assert_eq!(found.smtp.port, 587);
        for _ in 1..PERSON_LOOKUPS {
            ada.lookup_mail_settings("ada@example.test".to_owned())
                .await
                .unwrap();
        }
        let asked = site.heads().len();
        let e = ada
            .lookup_mail_settings("ada@example.test".to_owned())
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(site.heads().len(), asked, "nothing fetched when busy");
        // Another person has a budget of their own.
        let ben = engine.for_owner(OwnerId::new("ben").unwrap());
        assert!(ben
            .lookup_mail_settings("ada@example.test".to_owned())
            .await
            .unwrap()
            .found
            .is_some());
    }
}
