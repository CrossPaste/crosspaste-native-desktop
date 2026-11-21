//! Latest-value coalescing mailbox for bridging Rust background callbacks onto the GLib/GTK main
//! context.
//!
//! Per `docs/rewrite/ui-architecture.md`:
//! - A Rust callback pushes thread-safe snapshot data without blocking on UI work.
//! - Rapid updates coalesce to the latest value so a busy GTK main thread skips intermediate
//!   revisions.
//! - Closing the mailbox when a view closes discards any update already queued for that view.

use std::sync::{Arc, Mutex};

struct MailboxInner<T> {
    latest: Option<T>,
    scheduled: bool,
    closed: bool,
}

/// Thread-safe latest-value coalescing mailbox.
pub struct LatestValueMailbox<T> {
    inner: Mutex<MailboxInner<T>>,
}

impl<T> LatestValueMailbox<T> {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(MailboxInner {
                latest: None,
                scheduled: false,
                closed: false,
            }),
        })
    }

    /// Stores `value` as the newest pending update.
    ///
    /// Returns `true` if the caller should schedule a single wakeup on the UI main context.
    /// Returns `false` if a wakeup is already scheduled (value was coalesced) or if the mailbox
    /// has been closed (value was discarded).
    pub fn push(&self, value: T) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return false;
        }
        guard.latest = Some(value);
        if guard.scheduled {
            false
        } else {
            guard.scheduled = true;
            true
        }
    }

    /// Drains the latest pending value on the UI thread and clears the `scheduled` flag.
    ///
    /// Returns `None` if the mailbox was closed before the wakeup ran or if nothing was queued.
    pub fn take_latest(&self) -> Option<T> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.scheduled = false;
        if guard.closed {
            guard.latest = None;
            return None;
        }
        guard.latest.take()
    }

    /// Closes the mailbox and immediately drops any queued value so a closed view never applies
    /// stale updates.
    pub fn close(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.closed = true;
        guard.latest = None;
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_burst_updates_to_single_wakeup_and_latest_value() {
        let mailbox = LatestValueMailbox::<u64>::new();
        assert!(mailbox.push(1));
        assert!(!mailbox.push(2));
        assert!(!mailbox.push(3));
        assert_eq!(mailbox.take_latest(), Some(3));
        assert_eq!(mailbox.take_latest(), None);

        // After draining, the next push schedules a fresh wakeup.
        assert!(mailbox.push(4));
        assert_eq!(mailbox.take_latest(), Some(4));
    }

    #[test]
    fn closing_mailbox_discards_queued_and_future_updates() {
        let mailbox = LatestValueMailbox::<u64>::new();
        assert!(mailbox.push(42));
        mailbox.close();
        assert!(mailbox.is_closed());
        assert_eq!(mailbox.take_latest(), None);
        assert!(!mailbox.push(99));
        assert_eq!(mailbox.take_latest(), None);
    }
}
