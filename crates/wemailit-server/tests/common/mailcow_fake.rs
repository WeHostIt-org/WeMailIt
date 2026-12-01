//! A stand-in for People's Mailcow control (the `MailcowControl` seam) in the
//! People And Devices tests. Never contacts anything. The tests of the real
//! adapter over the Mailcow client use the HTTP fake in `mailcowfake.rs`
//! (`tests/mailcow.rs`).

use std::sync::Mutex;

use wemailit_server::mailcow_control::{
    BoxFuture, MailcowControl, MailcowFailure, MailcowMailbox, MailcowMailboxes, MailcowState,
    MailcowStatus,
};

/// What the fake answers, changeable while a test runs.
pub struct FakeMailcow {
    pub state: Mutex<MailcowState>,
    pub mailboxes: Mutex<Vec<MailcowMailbox>>,
    /// When set, `set_sign_in_blocked` fails with this.
    pub fail_with: Mutex<Option<MailcowFailure>>,
    /// Every change asked: (address, blocked).
    pub calls: Mutex<Vec<(String, bool)>>,
    /// When set, `set_sign_in_blocked` never answers (a request cut off
    /// while Mailcow is asked).
    pub hang: Mutex<bool>,
    /// Notified when a change is asked.
    pub asked: tokio::sync::Notify,
    /// When set, `set_sign_in_blocked` answers only after this long (a slow
    /// Mailcow that still answers).
    pub delay: Mutex<Option<std::time::Duration>>,
}

impl FakeMailcow {
    /// Changes allowed, with these mailbox addresses.
    pub fn with(state: MailcowState, addresses: &[&str]) -> Self {
        Self {
            state: Mutex::new(state),
            mailboxes: Mutex::new(
                addresses
                    .iter()
                    .map(|a| MailcowMailbox {
                        address: (*a).to_owned(),
                        name: format!("Mailbox {a}"),
                        created_at: Some(1_700_000_000),
                        sign_in_blocked: false,
                        turned_off: false,
                    })
                    .collect(),
            ),
            fail_with: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
            hang: Mutex::new(false),
            asked: tokio::sync::Notify::new(),
            delay: Mutex::new(None),
        }
    }

    pub fn hang(&self, on: bool) {
        *self.hang.lock().unwrap() = on;
    }

    pub fn delay(&self, by: Option<std::time::Duration>) {
        *self.delay.lock().unwrap() = by;
    }

    pub fn set_state(&self, s: MailcowState) {
        *self.state.lock().unwrap() = s;
    }

    pub fn fail(&self, f: Option<MailcowFailure>) {
        *self.fail_with.lock().unwrap() = f;
    }

    pub fn calls(&self) -> Vec<(String, bool)> {
        self.calls.lock().unwrap().clone()
    }
}

impl MailcowControl for FakeMailcow {
    fn status(&self) -> BoxFuture<'_, MailcowStatus> {
        let state = *self.state.lock().unwrap();
        Box::pin(async move {
            MailcowStatus {
                state,
                checked_at: Some(1_800_000_000),
            }
        })
    }

    fn mailboxes(&self) -> BoxFuture<'_, Result<MailcowMailboxes, MailcowFailure>> {
        let state = *self.state.lock().unwrap();
        let list = self.mailboxes.lock().unwrap().clone();
        Box::pin(async move {
            match state {
                MailcowState::NotSetUp => Err(MailcowFailure::NotSetUp),
                MailcowState::NotAnswering => Err(MailcowFailure::NotAnswering),
                MailcowState::KeyRefused => Err(MailcowFailure::KeyRefused),
                MailcowState::ReadOnly | MailcowState::ChangesAllowed => Ok(MailcowMailboxes {
                    read_at: 1_800_000_000,
                    mailboxes: list,
                }),
            }
        })
    }

    fn set_sign_in_blocked<'a>(
        &'a self,
        address: &'a str,
        blocked: bool,
    ) -> BoxFuture<'a, Result<(), MailcowFailure>> {
        self.calls
            .lock()
            .unwrap()
            .push((address.to_owned(), blocked));
        self.asked.notify_one();
        if *self.hang.lock().unwrap() {
            return Box::pin(std::future::pending());
        }
        let fail = *self.fail_with.lock().unwrap();
        let state = *self.state.lock().unwrap();
        let result = match (fail, state) {
            (Some(f), _) => Err(f),
            (None, MailcowState::NotSetUp) => Err(MailcowFailure::NotSetUp),
            (None, MailcowState::ReadOnly) => Err(MailcowFailure::ReadOnly),
            (None, MailcowState::NotAnswering) => Err(MailcowFailure::NotAnswering),
            (None, MailcowState::KeyRefused) => Err(MailcowFailure::KeyRefused),
            (None, MailcowState::ChangesAllowed) => {
                let mut list = self.mailboxes.lock().unwrap();
                // Mailcow's addresses are compared without case.
                match list
                    .iter_mut()
                    .find(|m| m.address.eq_ignore_ascii_case(address))
                {
                    Some(m) if m.turned_off => Err(MailcowFailure::TurnedOff),
                    Some(m) => {
                        m.sign_in_blocked = blocked;
                        Ok(())
                    }
                    None => Err(MailcowFailure::NoSuchMailbox),
                }
            }
        };
        let delay = *self.delay.lock().unwrap();
        Box::pin(async move {
            if let Some(by) = delay {
                tokio::time::sleep(by).await;
            }
            result
        })
    }
}
