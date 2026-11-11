//! Acceptor-side pairing v3 services: ports of `app/.../pairing/v3/*` in crosspaste-desktop.
//! The protocol primitives and the initiator engine live in `crosspaste_crypto::pairing`.

pub mod acceptance_window;
pub mod rate_limiter;
pub mod receipt_cache;
pub mod session_state;

use std::sync::Arc;

/// Epoch milliseconds, injected like Kotlin's `nowEpochMillis: () -> Long` so tests can move
/// time.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(crosspaste_core::time::now_epoch_millis)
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
