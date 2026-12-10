//! The desktop's own limits on mail commands, and the count of work that must
//! not be cut off when the app exits.
//!
//! The local owner is the only person, but a runaway UI loop (a bug that syncs,
//! sends or changes mail over and over) must not hammer the mail server. The
//! numbers are the server's per-person limits (`crates/wemailit-server/src/
//! throttle.rs` and `mail.rs`), see [`Policy::desktop`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;

/// At most `max` events per sliding `window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowLimit {
    /// Events allowed in the window.
    pub max: u32,
    /// The window.
    pub window: Duration,
}

/// The desktop's limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Sync requests (`mail_sync_account`). Server: 20 per 5 minutes.
    pub syncs: WindowLimit,
    /// Messages sent (or whose outcome is unknown). Server: 20 per 10 minutes.
    pub sends: WindowLimit,
    /// Recipients of messages sent. Server: 200 per hour.
    pub send_recipients: WindowLimit,
    /// Searches. Server: 120 per minute.
    pub searches: WindowLimit,
    /// Searches on the mail server (`mail_search_server`). Server: 20 per
    /// 10 minutes.
    pub server_searches: WindowLimit,
    /// Flag changes, moves, tags put on or taken off mail and changes of the
    /// tag list, counted before anything is looked at. Server: 120 per minute.
    pub actions: WindowLimit,
    /// Account checks: adding an account, changing its password, detecting
    /// settings. Each signs in to (or connects to) a mail server. Server: a
    /// person's sign-in budget is 20 password checks, one more every 3 minutes
    /// (`login_account_budget`); here 20 per 15 minutes, on top of the engine's
    /// own add-account limit (5 checks, one more each minute).
    pub checks: WindowLimit,
    /// How long one account check may take. Server: 15 seconds
    /// (`MailOptions::verify_timeout`).
    pub check_timeout: Duration,
    /// Searches running at once. Server: 2 per person.
    pub searches_at_once: usize,
    /// Flag changes, moves and tag changes on mail running at once. Server: 2
    /// per person.
    pub actions_at_once: usize,
    /// How long a sync command waits before answering "still running" (the sync
    /// goes on). Server: 20 seconds.
    pub sync_wait: Duration,
    /// How long a send waits for its Sent copy before answering `pending`.
    /// Server: 5 seconds.
    pub sent_copy_wait: Duration,
    /// Attachments saved (`mail_save_attachment`), counted before anything is
    /// looked at. Server: 60 downloads per minute.
    pub downloads: WindowLimit,
    /// Attachments being saved at once. Server: 2 downloads per person.
    pub downloads_at_once: usize,
    /// How long fetching an attachment from the engine may take. Server: the
    /// 30-second limit of every request.
    pub download_fetch_time: Duration,
    /// How long writing a saved attachment may take: this plus one second per
    /// `download_min_rate` bytes. Server: 60 seconds plus one second per 64 KiB
    /// for sending a download (`MailOptions::download_send_time`,
    /// `DOWNLOAD_MIN_BYTES_PER_SECOND`).
    pub download_send_time: Duration,
    /// See `download_send_time`, in bytes per second.
    pub download_min_rate: u64,
    /// Load Images requests (`mail_load_images`), counted before anything is
    /// looked at. Server: 30 per minute (`mail_images`).
    pub image_loads: WindowLimit,
    /// Pictures in mail (`mail_pictures`, `mail_picture_data`,
    /// `mail_save_picture`, `mail_save_pictures`, `mail_trust_sender`,
    /// `mail_trusted_senders`, `mail_remove_trusted_sender`), counted before
    /// anything is looked at. Server: 300 per minute (`mail_pictures`).
    pub pictures: WindowLimit,
    /// Filter requests and vacation reply saves (`mail_filters`,
    /// `mail_save_filters`, `mail_save_vacation`), counted before anything is
    /// looked at; each connects to the account's filter service. Server: 30
    /// per minute (`mail_filters`).
    pub filters: WindowLimit,
    /// Vacation reply reads (`mail_vacation`), counted before anything is
    /// looked at, apart from the saves (the mail window reads every
    /// account's reply when it opens). Server: 60 per minute
    /// (`mail_vacation_read`).
    pub vacation_reads: WindowLimit,
    /// Apply To Mail Already Here requests (`mail_apply_filter`, counting and
    /// applying), counted before anything is looked at. Server: 20 per minute
    /// (`mail_filter_apply`).
    pub filter_apply: WindowLimit,
    /// Contacts reads (`mail_address_books`, `mail_contacts_query`,
    /// `mail_contact`, `mail_contacts_sync_status`, `mail_contacts_senders`,
    /// `mail_contacts_forget_recent`), counted before anything is looked at.
    /// Server: 300 per minute (`mail_contacts`).
    pub contacts: WindowLimit,
    /// Contacts and lists turned into recipients
    /// (`mail_contacts_recipients`; each may look at up to 5,000 list
    /// members), counted before anything is looked at. Server: 60 per
    /// minute (`mail_contacts_recipients`).
    pub contacts_recipients: WindowLimit,
    /// Find Duplicates over a whole account (`mail_contact_duplicates`
    /// without `contactId`; each compares up to 5,000 people), counted
    /// before anything is looked at. Server: 20 per 5 minutes
    /// (`mail_contacts_duplicates`).
    pub contacts_duplicates: WindowLimit,
    /// Address completions (`mail_contacts_complete`). Server: 300 per
    /// minute (`mail_contacts_complete`).
    pub contacts_complete: WindowLimit,
    /// Contacts syncs started (`mail_contacts_sync`). Server: 20 in 5
    /// minutes (`mail_contacts_sync`).
    pub contacts_sync: WindowLimit,
    /// Contacts changes and exports (`mail_contact_create`,
    /// `mail_contact_update`, `mail_contact_copy`, `mail_contacts_delete`,
    /// `mail_contacts_restore`, `mail_contacts_export`), counted before
    /// anything is looked at. Server: 60 per minute (`mail_contacts_write`).
    pub contacts_write: WindowLimit,
    /// Calendar reads and show/hide (`mail_calendars`,
    /// `mail_calendar_sync_status`, `mail_calendar_set_shown`,
    /// `mail_calendar_events`, `mail_calendar_event`, `mail_calendar_search`,
    /// `mail_message_invitation`, `mail_calendar_subscriptions_removed`,
    /// `mail_calendar_import_preview`, `mail_calendar_import_forget`),
    /// counted before anything is looked at. Server: 300 per minute (`mail_calendar`).
    pub calendar: WindowLimit,
    /// Calendar syncs started (`mail_calendar_sync`). Server: 20 in 5
    /// minutes (`mail_calendar_sync`).
    pub calendar_sync: WindowLimit,
    /// Calendar changes (`mail_calendar_event_create`, `_update`, `_delete`,
    /// `_transfer`, `mail_calendar_restore`, `mail_calendar_set_settings`,
    /// `mail_calendar_reminder_state`, `mail_calendar_event_answer`,
    /// `mail_message_invitation_answer`, `_update`, `_remove`,
    /// `mail_calendar_subscribe`, `mail_calendar_subscription_refresh`,
    /// `_update`, `_remove`, `_restore`, `mail_calendar_import_read`,
    /// `mail_calendar_import_events`, `mail_calendar_export`, which also
    /// counts as a download), counted
    /// before anything is looked at. Server: 60 per minute
    /// (`mail_calendar_write`). The answers (and a delete that sends a
    /// decline) also check `sends` and `send_recipients` first and count one
    /// send when an answer went out.
    pub calendar_write: WindowLimit,
    /// Busy-time questions of the Scheduling Assistant
    /// (`mail_calendar_free_busy`: each asks the mail server), counted before
    /// anything is looked at. Server: 30 per minute
    /// (`mail_calendar_free_busy`).
    pub calendar_free_busy: WindowLimit,
    /// Draft saves and Drafts folder changes (`mail_save_draft`,
    /// `mail_set_drafts_folder`), counted before anything is looked at.
    /// Server: 120 in 10 minutes (`mail_drafts`).
    pub drafts: WindowLimit,
    /// Drafts folder reads and drafts opened (`mail_drafts_folder`,
    /// `mail_open_draft`), counted before anything is looked at, apart from
    /// the saves. Server: 600 in 10 minutes (`mail_drafts_read`).
    pub drafts_read: WindowLimit,
}

impl Policy {
    /// The server's per-person numbers (one sync and one send at a time are not
    /// listed: they are always one).
    #[allow(clippy::too_many_lines)] // one entry per limit
    pub fn desktop() -> Self {
        Self {
            syncs: WindowLimit {
                max: 20,
                window: Duration::from_mins(5),
            },
            sends: WindowLimit {
                max: 20,
                window: Duration::from_mins(10),
            },
            send_recipients: WindowLimit {
                max: 200,
                window: Duration::from_hours(1),
            },
            searches: WindowLimit {
                max: 120,
                window: Duration::from_secs(60),
            },
            server_searches: WindowLimit {
                max: 20,
                window: Duration::from_mins(10),
            },
            actions: WindowLimit {
                max: 120,
                window: Duration::from_secs(60),
            },
            checks: WindowLimit {
                max: 20,
                window: Duration::from_mins(15),
            },
            check_timeout: Duration::from_secs(15),
            searches_at_once: 2,
            actions_at_once: 2,
            sync_wait: Duration::from_secs(20),
            sent_copy_wait: Duration::from_secs(5),
            downloads: WindowLimit {
                max: 60,
                window: Duration::from_secs(60),
            },
            downloads_at_once: 2,
            download_fetch_time: Duration::from_secs(30),
            download_send_time: Duration::from_secs(60),
            download_min_rate: 64 * 1024,
            image_loads: WindowLimit {
                max: 30,
                window: Duration::from_secs(60),
            },
            pictures: WindowLimit {
                max: 300,
                window: Duration::from_secs(60),
            },
            filters: WindowLimit {
                max: 30,
                window: Duration::from_secs(60),
            },
            vacation_reads: WindowLimit {
                max: 60,
                window: Duration::from_secs(60),
            },
            filter_apply: WindowLimit {
                max: 20,
                window: Duration::from_secs(60),
            },
            contacts: WindowLimit {
                max: 300,
                window: Duration::from_secs(60),
            },
            contacts_recipients: WindowLimit {
                max: 60,
                window: Duration::from_secs(60),
            },
            contacts_duplicates: WindowLimit {
                max: 20,
                window: Duration::from_mins(5),
            },
            contacts_complete: WindowLimit {
                max: 300,
                window: Duration::from_secs(60),
            },
            contacts_sync: WindowLimit {
                max: 20,
                window: Duration::from_mins(5),
            },
            contacts_write: WindowLimit {
                max: 60,
                window: Duration::from_secs(60),
            },
            calendar: WindowLimit {
                max: 300,
                window: Duration::from_secs(60),
            },
            calendar_sync: WindowLimit {
                max: 20,
                window: Duration::from_mins(5),
            },
            calendar_write: WindowLimit {
                max: 60,
                window: Duration::from_secs(60),
            },
            calendar_free_busy: WindowLimit {
                max: 30,
                window: Duration::from_secs(60),
            },
            drafts: WindowLimit {
                max: 120,
                window: Duration::from_mins(10),
            },
            drafts_read: WindowLimit {
                max: 600,
                window: Duration::from_mins(10),
            },
        }
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self::desktop()
    }
}

/// The events of one [`WindowLimit`] (each with a weight, for recipients).
#[derive(Debug, Default)]
pub struct Window {
    events: VecDeque<(Instant, u32)>,
}

impl Window {
    fn prune(&mut self, limit: WindowLimit, now: Instant) {
        while let Some((at, _)) = self.events.front() {
            if now.saturating_duration_since(*at) < limit.window {
                break;
            }
            self.events.pop_front();
        }
    }

    fn used(&self) -> u64 {
        self.events.iter().map(|(_, n)| u64::from(*n)).sum()
    }

    /// Seconds until enough room for `n` more, if there is none now.
    fn wait_for(&self, limit: WindowLimit, n: u32, now: Instant) -> Option<u64> {
        let used = self.used();
        if used + u64::from(n) <= u64::from(limit.max) {
            return None;
        }
        // The oldest events must leave the window until `n` fit.
        let mut freed = 0u64;
        let need = used + u64::from(n) - u64::from(limit.max);
        for (at, weight) in &self.events {
            freed += u64::from(*weight);
            if freed >= need {
                let leaves = *at + limit.window;
                return Some(leaves.saturating_duration_since(now).as_secs().max(1));
            }
        }
        // More than the whole window allows.
        Some(limit.window.as_secs().max(1))
    }

    /// Checks that `n` more fit, without counting them.
    ///
    /// # Errors
    ///
    /// Seconds to wait.
    pub fn check(&mut self, limit: WindowLimit, n: u32, now: Instant) -> Result<(), u64> {
        self.prune(limit, now);
        self.wait_for(limit, n, now).map_or(Ok(()), Err)
    }

    /// Counts `n` more (after a successful [`Self::check`], or unconditionally
    /// for something that already happened).
    pub fn add(&mut self, limit: WindowLimit, n: u32, now: Instant) {
        self.prune(limit, now);
        self.events.push_back((now, n));
    }

    /// Checks and counts one event.
    ///
    /// # Errors
    ///
    /// Seconds to wait; nothing is counted then.
    pub fn hit(&mut self, limit: WindowLimit, now: Instant) -> Result<(), u64> {
        self.check(limit, 1, now)?;
        self.add(limit, 1, now);
        Ok(())
    }
}

/// Work that must finish before the app exits (sends and their Sent copies,
/// flag changes and moves): a count, and a way to wait until it is zero.
#[derive(Debug, Clone, Default)]
pub struct InFlight {
    inner: Arc<InFlightInner>,
}

#[derive(Debug, Default)]
struct InFlightInner {
    count: AtomicUsize,
    idle: Notify,
}

/// One unit of [`InFlight`] work; dropping it ends it.
#[derive(Debug)]
pub struct InFlightGuard {
    inner: Arc<InFlightInner>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.inner.count.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.inner.idle.notify_waiters();
        }
    }
}

impl InFlight {
    /// Starts one unit of work.
    pub fn start(&self) -> InFlightGuard {
        self.inner.count.fetch_add(1, Ordering::AcqRel);
        InFlightGuard {
            inner: self.inner.clone(),
        }
    }

    /// Units of work running.
    pub fn count(&self) -> usize {
        self.inner.count.load(Ordering::Acquire)
    }

    /// Waits until no work runs, at most `limit`. Returns whether it is idle.
    pub async fn wait_idle(&self, limit: Duration) -> bool {
        let wait = async {
            loop {
                let notified = self.inner.idle.notified();
                tokio::pin!(notified);
                // Registered before the check, so a drop in between is not missed.
                notified.as_mut().enable();
                if self.count() == 0 {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(limit, wait).await.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_refuses_past_its_maximum_and_frees_up_over_time() {
        let limit = WindowLimit {
            max: 3,
            window: Duration::from_secs(60),
        };
        let mut w = Window::default();
        let t0 = Instant::now();
        for i in 0..3 {
            w.hit(limit, t0 + Duration::from_secs(i)).unwrap();
        }
        let wait = w.hit(limit, t0 + Duration::from_secs(10)).unwrap_err();
        assert_eq!(wait, 50, "until the first event leaves the window");
        // A refusal counts nothing.
        assert_eq!(w.used(), 3);
        w.hit(limit, t0 + Duration::from_secs(60)).unwrap();
    }

    #[test]
    fn weighted_events_count_their_weight() {
        let limit = WindowLimit {
            max: 200,
            window: Duration::from_secs(3600),
        };
        let mut w = Window::default();
        let t0 = Instant::now();
        w.check(limit, 150, t0).unwrap();
        w.add(limit, 150, t0);
        assert!(w.check(limit, 51, t0).is_err());
        w.check(limit, 50, t0).unwrap();
        // More than the window ever allows waits a whole window.
        assert_eq!(Window::default().check(limit, 201, t0), Err(3600));
    }

    #[tokio::test]
    async fn in_flight_work_is_counted_until_its_guards_drop() {
        let work = InFlight::default();
        assert!(work.wait_idle(Duration::from_millis(10)).await);
        let a = work.start();
        let b = work.start();
        assert_eq!(work.count(), 2);
        assert!(!work.wait_idle(Duration::from_millis(20)).await);
        let waiter = {
            let work = work.clone();
            tokio::spawn(async move { work.wait_idle(Duration::from_secs(5)).await })
        };
        drop(a);
        tokio::task::yield_now().await;
        drop(b);
        assert!(waiter.await.unwrap());
        assert_eq!(work.count(), 0);
    }
}
