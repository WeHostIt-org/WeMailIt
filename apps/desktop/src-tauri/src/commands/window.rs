//! The main window's close while the page has changes that are not saved
//! (a contact being edited), and its taskbar button when a reminder is due.
//!
//! A webview window closed by the system (the title bar's Close, Alt+F4)
//! does not ask the page (`beforeunload` is not run), so the page tells the
//! app instead:
//!
//! - `window_close_guard {guarded, onCloseRequested}`: while `guarded` is
//!   true, closing the main window is held and the page is told through the
//!   `onCloseRequested` channel (a Tauri `Channel`, which carries the message
//!   back to this page only and needs no event permission). The page asks
//!   "Discard Your Changes?". `guarded: false` lets the window close as
//!   usual again.
//! - `window_close`: after Discard Changes. The guard is dropped and the
//!   window is closed the usual way (the exit then goes on as for any close).
//! - `window_request_attention`: a reminder is due. The main window's
//!   taskbar button flashes when the window is not in front ([`attention`]);
//!   it takes no argument and does nothing else.
//!
//! None of them has a server operation (the browser has its own
//! `beforeunload` question). All act on the main window only; another
//! window (there is none) is ignored. When the page cannot be told (its
//! channel is gone), the window closes as usual: a close is never lost.

use std::sync::Mutex;

use tauri::ipc::Channel;

/// The window commands, in the order of [`super::COMMANDS`].
pub const WINDOW_COMMANDS: &[&str] = &[
    "window_close_guard",
    "window_close",
    "window_request_attention",
];

/// How the main window asks for attention when a reminder is due: the
/// taskbar button flashes (until the window is brought to the front) when
/// the window is not in front; nothing when it is (the page shows the
/// reminder).
#[must_use]
pub fn attention(focused: bool) -> Option<tauri::UserAttentionType> {
    (!focused).then_some(tauri::UserAttentionType::Informational)
}

/// Whether closing the main window asks the page first, and how it is asked.
#[derive(Default)]
pub struct CloseGuard {
    page: Mutex<Option<Channel<()>>>,
}

impl CloseGuard {
    /// Holds closes and tells `page` while `guarded`; else closes as usual.
    pub fn set(&self, guarded: bool, page: Channel<()>) {
        *self.lock() = guarded.then_some(page);
    }

    /// Closes as usual again (after Discard Changes, or when the window is
    /// gone).
    pub fn clear(&self) {
        *self.lock() = None;
    }

    /// Whether the guard is on.
    #[must_use]
    pub fn guarded(&self) -> bool {
        self.lock().is_some()
    }

    /// A close was asked for: whether to hold it. The page is told when it
    /// is held; a page that cannot be told is let go (and the guard
    /// dropped), so the window closes.
    pub fn close_requested(&self) -> bool {
        let mut page = self.lock();
        let Some(channel) = page.as_ref() else {
            return false;
        };
        if channel.send(()).is_ok() {
            return true;
        }
        tracing::debug!(
            code = "close_guard_unreachable",
            "the page could not be asked; closing"
        );
        *page = None;
        false
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Channel<()>>> {
        self.page
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::{attention, CloseGuard};
    use tauri::ipc::Channel;

    fn channel(told: &Arc<AtomicUsize>, works: bool) -> Channel<()> {
        let told = told.clone();
        Channel::new(move |_| {
            told.fetch_add(1, Ordering::SeqCst);
            if works {
                Ok(())
            } else {
                Err(tauri::Error::WebviewNotFound)
            }
        })
    }

    #[test]
    fn without_a_draft_the_window_closes_as_usual() {
        let guard = CloseGuard::default();
        assert!(!guard.close_requested());
        let told = Arc::new(AtomicUsize::new(0));
        guard.set(false, channel(&told, true));
        assert!(!guard.guarded());
        assert!(!guard.close_requested());
        assert_eq!(told.load(Ordering::SeqCst), 0, "the page is not asked");
    }

    #[test]
    fn with_a_draft_the_close_is_held_and_the_page_asked_each_time() {
        let guard = CloseGuard::default();
        let told = Arc::new(AtomicUsize::new(0));
        guard.set(true, channel(&told, true));
        assert!(guard.close_requested());
        // Keep Editing, then Close again: asked again.
        assert!(guard.close_requested());
        assert_eq!(told.load(Ordering::SeqCst), 2);
        // Discard Changes: `window_close` drops the guard, the close goes on.
        guard.clear();
        assert!(!guard.close_requested());
        assert_eq!(told.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_due_reminder_flashes_only_a_window_not_in_front() {
        assert!(matches!(
            attention(false),
            Some(tauri::UserAttentionType::Informational)
        ));
        assert!(attention(true).is_none());
    }

    #[test]
    fn a_page_that_cannot_be_asked_never_keeps_the_window_open() {
        let guard = CloseGuard::default();
        let told = Arc::new(AtomicUsize::new(0));
        guard.set(true, channel(&told, false));
        assert!(!guard.close_requested());
        assert!(!guard.guarded());
        assert_eq!(told.load(Ordering::SeqCst), 1);
    }
}
