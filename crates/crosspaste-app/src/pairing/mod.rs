//! Pairing v3 services (both roles): ports of `app/.../pairing/v3/*` in crosspaste-desktop.
//! The protocol primitives and the initiator engine live in `crosspaste_crypto::pairing`.

pub mod acceptance_window;
pub mod error_mapping;
pub mod protocol_service;
pub mod qr_token_service;
pub mod rate_limiter;
pub mod receipt_cache;
pub mod session;
pub mod session_state;
pub mod session_store;
#[cfg(test)]
pub(crate) mod test_support;
pub mod version_coordinator;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

// Acceptor policy defaults (Kotlin `PairingV3`). The protocol allows endpoints to tune them.

pub const DEFAULT_PIN_LIFETIME_MILLIS: i64 = 30 * 1000;
pub const DEFAULT_GENERATION_GRACE_MILLIS: i64 = 15 * 1000;
pub const DEFAULT_SESSION_TTL_MILLIS: i64 = 10 * 60 * 1000;
pub const DEFAULT_RECEIPT_TTL_MILLIS: i64 = 10 * 60 * 1000;
/// How long a consumed intent stays replay-blocked; outlives the session TTL so a replayed
/// completed or rejected intent cannot open a fresh session with a new PIN.
pub const DEFAULT_INTENT_TOMBSTONE_TTL_MILLIS: i64 = 30 * 60 * 1000;
pub const DEFAULT_MAX_ACTIVE_INCOMING_SESSIONS: usize = 4;
pub const DEFAULT_MAX_INTENT_TOMBSTONES: usize = 64;
/// Hard protocol rule, not tunable: one failed proof invalidates the generation.
pub const MAX_PROOF_ATTEMPTS_PER_GENERATION: u32 = 1;
/// Cumulative proof-failure budget of one acceptance window, across peers and generations.
pub const MAX_ACCEPTOR_PROOF_FAILURES: u32 = 10;

/// Epoch milliseconds, injected like Kotlin's `nowEpochMillis: () -> Long` so tests can move
/// time.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(crosspaste_core::time::now_epoch_millis)
}

/// Locks without propagating poison: the guarded maps and counters are valid after every
/// statement, so a panic in one request must not lock every later one out.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Publishes state to a watch channel without holding the state's own lock (Kotlin
/// `publishState`). `snapshot` and `version` each take that lock briefly. A publisher that raced
/// with a newer change resends until the version it published is still current, so the channel
/// always ends on the latest state; equal values are not re-notified.
///
/// Sending while holding the state lock would deadlock against a reader that holds a
/// `watch::Ref` and then calls into the service.
pub(crate) fn publish_latest<T: PartialEq>(
    sender: &watch::Sender<T>,
    snapshot: impl Fn() -> (T, u64),
    version: impl Fn() -> u64,
) {
    loop {
        let (value, published) = snapshot();
        sender.send_if_modified(|current| {
            let changed = *current != value;
            if changed {
                *current = value;
            }
            changed
        });
        if version() == published {
            return;
        }
    }
}

#[cfg(test)]
pub(crate) mod test_clock {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::Clock;

    /// A clock that only moves when told to.
    #[derive(Clone, Default)]
    pub struct ManualClock(Arc<AtomicI64>);

    impl ManualClock {
        pub fn advance(&self, millis: i64) {
            self.0.fetch_add(millis, Ordering::SeqCst);
        }

        pub fn clock(&self) -> Clock {
            let now = self.0.clone();
            Arc::new(move || now.load(Ordering::SeqCst))
        }
    }
}
