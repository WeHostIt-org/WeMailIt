//! Busy times for the Scheduling Assistant ([`crate::calendar::freebusy`]).
//!
//! - **Through the person's own account only.** The calendar id is looked up
//!   within the owner and the accounts the scope sees first (another
//!   person's, a missing one: "not found"); the question goes to that
//!   account's own calendar service, signed in as the account, with the
//!   account as the organizer. No other host is ever asked.
//! - **Only people on the account's own mail server are named** in the
//!   question (decision 11); the rest are answered "outside" without asking.
//! - **Only busy times come back** (decision 10): the answer is read into
//!   [`crate::calendar::freebusy::BusyPeriod`]s and nothing else.
//! - Nothing is stored, and nothing of the question or the answer (no
//!   address, no time) is logged: only how it ended.
//! - The account's gate is held (`Access::Shared`), so removing the account
//!   ends the question; the DAV claim of syncs is not taken (nothing is
//!   written), so a running calendar sync does not keep the assistant
//!   waiting. Whatever goes wrong with the calendar service is an outcome
//!   ([`FreeBusyOutcome`]), never an error.

use tokio::time::Instant;

use super::contacts::unix_now;
use super::dav::{ended, DavOpen, Ended};
use super::{Access, Scope};
use crate::calendar::freebusy::{
    check_query, on_own_server, read_answer, request_body, rows, FreeBusy, FreeBusyOutcome,
    FreeBusyQuery, QueryProblem, FREE_BUSY_TIME,
};
use crate::dav::freebusy::{ask, outbox, Asked};
use crate::error::{Error, Result};

/// The field a refused query names.
fn problem(p: &QueryProblem) -> Error {
    let field = match p {
        QueryProblem::EmptyRange | QueryProblem::RangeTooLong => "to",
        QueryProblem::TooManyPeople | QueryProblem::NotAnAddress(_) => "people",
    };
    Error::InvalidAction {
        field,
        reason: format!("{}.", capitalised(p.describe())),
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// How the question to the calendar service ended.
enum Ending {
    Answered(Vec<u8>),
    Outcome(FreeBusyOutcome),
}

impl Scope {
    /// [`OwnerHandle::calendar_free_busy`](crate::OwnerHandle::calendar_free_busy).
    pub(crate) async fn calendar_free_busy(&self, query: FreeBusyQuery) -> Result<FreeBusy> {
        let cal = self.writable_cal(query.calendar).await?;
        let own = self.own_address(cal.account).await?;
        if own.trim().is_empty() {
            // The account has gone since the calendar was found: nothing to
            // ask as.
            return Err(Error::NotFound {
                what: "calendar",
                id: query.calendar.0,
            });
        }
        let people =
            check_query(&query.people, &own, query.from, query.to).map_err(|p| problem(&p))?;
        let (from, to) = (query.from, query.to);
        // The account's own row, then everyone on its own mail server.
        let asked: Vec<String> = std::iter::once(own.clone())
            .chain(people.iter().filter(|p| on_own_server(p, &own)).cloned())
            .collect();
        let uid = crate::contacts::edit::new_uid()?;
        let body = request_body(&uid, unix_now(), &own, &asked, from, to);

        let ending = self.ask_free_busy(&cal, body).await?;
        let (outcome, answers) = match ending {
            Ending::Outcome(outcome) => (outcome, None),
            Ending::Answered(answer) => {
                let read =
                    super::calendar_write::blocking(move || read_answer(&answer, &asked, from, to))
                        .await;
                match read {
                    Ok(Some(map)) => (FreeBusyOutcome::Answered, Some(map)),
                    // Not a schedule response, or reading it failed: the
                    // answer is not usable, an outcome and never an error.
                    Ok(None) | Err(_) => (FreeBusyOutcome::NotOffered, None),
                }
            }
        };
        tracing::debug!(
            account = cal.account.0,
            outcome = ?outcome,
            "calendar: busy times asked"
        );
        Ok(FreeBusy {
            outcome,
            from,
            to,
            people: rows(&own, &people, answers),
        })
    }

    /// Asks the calendar service of `cal`'s account (on the host the
    /// calendar was found on) the question `body`, within
    /// [`FREE_BUSY_TIME`].
    async fn ask_free_busy(
        &self,
        cal: &crate::store::WritableCalendar,
        body: Vec<u8>,
    ) -> Result<Ending> {
        let access = self.access(cal.account, Access::Shared).await?;
        let account = access.account.clone();
        let deadline = Instant::now() + FREE_BUSY_TIME;
        let host = cal.host.clone();
        let run = async {
            let mut session = match self.open_dav(&account, deadline).await? {
                DavOpen::Unavailable(_) => {
                    return Ok(Ending::Outcome(FreeBusyOutcome::Unavailable))
                }
                DavOpen::SignInRefused => {
                    return Ok(Ending::Outcome(FreeBusyOutcome::SignInRefused))
                }
                DavOpen::Ready(session, opened) if opened == host => session,
                // The account was pointed at another mail host since the
                // calendar was found: not the calendar's service.
                DavOpen::Ready(..) => return Ok(Ending::Outcome(FreeBusyOutcome::Unavailable)),
            };
            let asked = async {
                let Some(outbox) = outbox(&mut session).await? else {
                    return Ok(Ending::Outcome(FreeBusyOutcome::NotOffered));
                };
                Ok(match ask(&mut session, outbox, body).await? {
                    Asked::Answered(answer) => Ending::Answered(answer),
                    Asked::NotOffered => Ending::Outcome(FreeBusyOutcome::NotOffered),
                })
            };
            match asked.await {
                Ok(ending) => Ok(ending),
                Err(e) => match ended(e) {
                    Ended::Unavailable(_) => Ok(Ending::Outcome(FreeBusyOutcome::Unavailable)),
                    Ended::SignInRefused => Ok(Ending::Outcome(FreeBusyOutcome::SignInRefused)),
                    // The service answered with an error of its own.
                    Ended::Failed(Error::Dav(_)) => {
                        Ok(Ending::Outcome(FreeBusyOutcome::Unavailable))
                    }
                    Ended::Failed(e) => Err(e),
                },
            }
        };
        Box::pin(access.interruptible(async {
            match tokio::time::timeout_at(deadline, Box::pin(run)).await {
                Ok(done) => done,
                Err(_) => Ok(Ending::Outcome(FreeBusyOutcome::Unavailable)),
            }
        }))
        .await
    }
}
