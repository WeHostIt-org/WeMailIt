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
//! - at most [`LOOKUPS_AT_ONCE`] lookups run in the engine, so they can hold
//!   at most that share of the calendar fetcher's
//!   [`crate::calendar_feed::FETCHES_AT_ONCE`] slots: calendar refresh
//!   always has the rest;
//! - each lookup also takes one of those slots, so lookups and calendar
//!   fetches together never pass that number;
//! - the addresses are those of the calendar fetcher: `https` on port 443,
//!   never a private, local, link-local, metadata or reserved address (also
//!   after a redirect, and a redirect only within the address's domain),
//!   and the operator's deny list on the server;
//! - every request (each redirect too) is counted in the fetcher's budget
//!   per site ([`crate::calendar_feed::SiteBudget`]) for the person, with
//!   their calendar fetches, and honours a site's hold after `429` / `503`:
//!   a source over its budget or held is `busy`, not unreachable.
//!
//! These limits are per person (owner) and per engine. A future route that
//! lets someone look up **before** they are a signed-in person (a setup
//! step, a shared owner) needs its own limits per session and per client
//! address as well: under one shared owner every caller would share one
//! turn and one budget, and with a fresh owner per request there would be
//! no limit at all.
//!
//! The log line has the outcome and the source only: never the address, the
//! domain is at debug level.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use super::Scope;
use crate::autoconfig::{lookup_address, lookup_as, MailSettingsLookup};
use crate::error::{Error, Result};
use crate::owner::OwnerId;

/// Most lookups one person starts within [`PERSON_LOOKUP_WINDOW`].
pub const PERSON_LOOKUPS: usize = 10;
/// The window [`PERSON_LOOKUPS`] is counted in.
pub const PERSON_LOOKUP_WINDOW: Duration = Duration::from_mins(10);
/// Lookups running at once in the engine: half of the calendar fetcher's
/// [`crate::calendar_feed::FETCHES_AT_ONCE`] slots, so calendar refresh
/// always has at least the other half.
pub const LOOKUPS_AT_ONCE: usize = crate::calendar_feed::FETCHES_AT_ONCE / 2;
// Calendar refresh keeps at least as many slots as lookups may take.
const _: () = assert!(
    LOOKUPS_AT_ONCE >= 1
        && crate::calendar_feed::FETCHES_AT_ONCE - LOOKUPS_AT_ONCE >= LOOKUPS_AT_ONCE
);

const BUSY_RUNNING: &str = "A lookup of mail settings is running already. Try again in a moment";
const BUSY_MANY: &str = "Too many lookups of mail settings in a short time. Try again in a few \
                         minutes, or enter the settings yourself";
const BUSY_ENGINE: &str = "Many addresses are being looked up at once. Try again in a moment";
const NOT_AN_ADDRESS: &str = "not an email address whose domain can be looked up";

/// Whether `err`, from [`crate::OwnerHandle::lookup_mail_settings`], is the
/// person's limit of [`PERSON_LOOKUPS`] in [`PERSON_LOOKUP_WINDOW`] (try again
/// in minutes), rather than a lookup already running or every place taken
/// (try again in a moment). Both are [`crate::ErrorCode::Busy`].
pub fn is_lookup_limit(err: &crate::MailError) -> bool {
    err.code == crate::ErrorCode::Busy && err.message == format!("{BUSY_MANY}.")
}

/// The engine's limits on lookups ([`super::Inner::lookup_limits`]).
#[derive(Debug)]
pub(crate) struct LookupLimits {
    /// Owners with a lookup running.
    running: Mutex<HashSet<OwnerId>>,
    /// When each owner started the lookups of the last
    /// [`PERSON_LOOKUP_WINDOW`].
    asked: Mutex<HashMap<OwnerId, VecDeque<Instant>>>,
    /// [`LOOKUPS_AT_ONCE`] places for running lookups.
    pub(crate) places: Semaphore,
}

impl Default for LookupLimits {
    fn default() -> Self {
        Self {
            running: Mutex::default(),
            asked: Mutex::default(),
            places: Semaphore::new(LOOKUPS_AT_ONCE),
        }
    }
}

impl LookupLimits {
    /// Counts one lookup `owner` asks for; `false` (nothing counted) at
    /// [`PERSON_LOOKUPS`] in the window.
    pub(crate) fn count(&self, owner: &OwnerId) -> bool {
        // Nothing that can panic runs under these locks; if something ever
        // did, the counts stay usable rather than every lookup turning busy.
        let mut all = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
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
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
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
        self.limits
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.owner);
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
        // A share of the fetch slots only: calendar refresh keeps the rest.
        let Ok(_place) = limits.places.try_acquire() else {
            return Err(Error::Busy(BUSY_ENGINE.into()));
        };
        let feeds = self.feeds();
        let Ok(_slot) = feeds.slot().await else {
            return Err(Error::Busy(BUSY_ENGINE.into()));
        };
        tracing::debug!(owner = %self.owner, domain = %address.domain, "mail settings lookup");
        let server = self.inner().connector.policy().is_server();
        // Counted in each site's budget for this person, as their calendar
        // fetches are, and honouring the sites' holds.
        let found = lookup_as(&feeds, self.owner.as_str(), &address, server).await;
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
    use crate::calendar_feed::tests::{fetcher, plain, Reply, Site};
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

    fn dns() -> std::sync::Arc<FixedDns> {
        let dns = FixedDns::new();
        dns.set("autoconfig.example.test", &["127.0.0.1".parse().unwrap()]);
        dns.set("example.test", &["127.0.0.1".parse().unwrap()]);
        // Only resolved for the host check, never connected to.
        dns.set("mail.example.test", &["93.184.216.34".parse().unwrap()]);
        dns
    }

    fn engine_for(site: &Site) -> Scope {
        let engine = Engine::with_connector(Connector::default());
        engine.set_feeds(fetcher(&dns(), site));
        engine
    }

    /// Waits until the site has been asked `n` times.
    async fn asked(site: &Site, n: usize) {
        for _ in 0..500 {
            if site.heads().len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the site was not asked");
    }

    #[tokio::test]
    async fn a_second_lookup_while_one_runs_is_busy() {
        let site = Site::start(vec![(FIRST, Reply::Silent)]).await;
        let engine = engine_for(&site);
        let ada = engine.for_owner(OwnerId::new("ada").unwrap());
        let first = ada.lookup_mail_settings("ada@example.test".to_owned());
        let second = async {
            asked(&site, 1).await;
            ada.lookup_mail_settings("ada@example.test".to_owned())
                .await
        };
        let e = tokio::select! {
            _ = first => panic!("the silent site answered"),
            got = second => got.unwrap_err(),
        };
        assert_eq!(e.code, ErrorCode::Busy);
        assert!(e.message.contains("running already"), "{}", e.message);
        assert!(!is_lookup_limit(&e), "running is not the limit");
        assert_eq!(site.heads().len(), 1, "the second asked nothing");
        // The first was dropped: its turn is given back.
        site.set(FIRST, plain(FILE));
        assert!(ada
            .lookup_mail_settings("ada@example.test".to_owned())
            .await
            .unwrap()
            .found
            .is_some());
    }

    #[tokio::test]
    async fn lookups_keep_to_their_share_of_the_fetch_slots() {
        let site = Site::start(vec![(FIRST, plain(FILE))]).await;
        let engine = engine_for(&site);
        let ada = engine.for_owner(OwnerId::new("ada").unwrap());
        // Every lookup place taken (other people's lookups running).
        let held = engine
            .inner()
            .lookup_limits
            .places
            .try_acquire_many(u32::try_from(LOOKUPS_AT_ONCE).unwrap())
            .unwrap();
        let e = ada
            .lookup_mail_settings("ada@example.test".to_owned())
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Busy);
        assert!(e.message.contains("at once"), "{}", e.message);
        assert!(!is_lookup_limit(&e), "every place taken is not the limit");
        drop(held);
        // Lookups alone can never take every fetch slot: calendar fetches
        // still get the rest while LOOKUPS_AT_ONCE run.
        let feeds = engine.feeds();
        let mut calendar = Vec::new();
        for _ in 0..crate::calendar_feed::FETCHES_AT_ONCE - LOOKUPS_AT_ONCE {
            calendar.push(feeds.slot().await.unwrap());
        }
        assert!(ada
            .lookup_mail_settings("ada@example.test".to_owned())
            .await
            .unwrap()
            .found
            .is_some());
        assert_eq!(site.heads().len(), 1);
    }

    #[tokio::test]
    async fn a_lookup_is_busy_when_every_fetch_slot_is_taken() {
        let site = Site::start(vec![(FIRST, plain(FILE))]).await;
        let engine = engine_for(&site);
        let feeds = engine.feeds();
        let mut held = Vec::new();
        for _ in 0..crate::calendar_feed::FETCHES_AT_ONCE {
            held.push(feeds.slot().await.unwrap());
        }
        let ada = engine.for_owner(OwnerId::new("ada").unwrap());
        let e = ada
            .lookup_mail_settings("ada@example.test".to_owned())
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(site.heads(), Vec::<String>::new(), "nothing was asked");
    }

    #[tokio::test]
    async fn the_engine_looks_up_for_a_person_within_their_budget() {
        let site = Site::start(vec![(FIRST, plain(FILE))]).await;
        let engine = engine_for(&site);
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
        assert_eq!(
            found.imap_host,
            crate::autoconfig::HostCheck {
                place: crate::autoconfig::HostPlace::InDomain,
                addresses: crate::autoconfig::HostAddresses::Public,
            }
        );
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
        assert!(is_lookup_limit(&e), "{}", e.message);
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
