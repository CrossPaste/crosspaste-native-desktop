//! Live per-paste file/image sync transfer progress tracker, ported from Kotlin
//! `PasteSyncProcessManager` / `DefaultPasteSyncProcessManager`.
//!
//! Tracks active chunked or multi-file transfers keyed by local `paste_id` and publishes
//! ordered, coalescible snapshots over a `tokio::sync::watch` channel for native UI layers.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

/// Active transfer progress entry for a single clipboard item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PasteSyncProgressEntry {
    pub paste_id: i64,
    /// Progress fraction in `0.0..=1.0`.
    pub progress: f32,
}

struct TaskTracker {
    token: u64,
    completed: Vec<bool>,
    completed_count: usize,
}

impl TaskTracker {
    fn new(token: u64, total_steps: usize) -> Self {
        Self {
            token,
            completed: vec![false; total_steps],
            completed_count: 0,
        }
    }

    fn mark_step(&mut self, index: usize) -> bool {
        let Some(slot) = self.completed.get_mut(index) else {
            return false;
        };
        if *slot {
            return false;
        }
        *slot = true;
        self.completed_count += 1;
        true
    }

    fn progress(&self) -> f32 {
        if self.completed.is_empty() {
            return 0.0;
        }
        (self.completed_count as f32 / self.completed.len() as f32).clamp(0.0, 1.0)
    }
}

/// Shared registry of active file/image transfer progress keyed by `paste_id`.
///
/// Mirrors Kotlin `DefaultPasteSyncProcessManager`:
/// - Each transfer registers a bounded step count (`chunk_count` or file count) and receives an
///   RAII [`ProgressGuard`].
/// - Completing a step updates the item's fraction (`completed / total`) deduplicated by step
///   index (so retried chunks never over-count).
/// - Calling [`ProgressGuard::clear`] or dropping the guard removes the entry (scoped by an
///   internal generation token so an older cancelled transfer can never erase a newer transfer
///   for the same `paste_id`).
pub struct PasteSyncProgressManager {
    tasks: Mutex<BTreeMap<i64, TaskTracker>>,
    next_token: AtomicU64,
    tx: watch::Sender<Arc<Vec<PasteSyncProgressEntry>>>,
}

impl Default for PasteSyncProgressManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PasteSyncProgressManager {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(Arc::new(Vec::new()));
        Self {
            tasks: Mutex::new(BTreeMap::new()),
            next_token: AtomicU64::new(1),
            tx,
        }
    }

    /// Starts tracking a transfer for `paste_id` consisting of `total_steps` discrete steps
    /// (typically chunk count or whole-file count). Returns an RAII guard that automatically
    /// clears the entry on completion, failure, or cancellation.
    pub fn start(self: &Arc<Self>, paste_id: i64, total_steps: usize) -> ProgressGuard {
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.insert(paste_id, TaskTracker::new(token, total_steps));
        self.publish_locked(&tasks);
        ProgressGuard {
            manager: Arc::clone(self),
            paste_id,
            token,
            cleared: AtomicBool::new(false),
        }
    }

    /// Returns the current ordered list of active transfer progress entries.
    pub fn snapshot(&self) -> Arc<Vec<PasteSyncProgressEntry>> {
        self.tx.borrow().clone()
    }

    /// Subscribes to coalesced progress snapshot updates.
    pub fn subscribe(&self) -> watch::Receiver<Arc<Vec<PasteSyncProgressEntry>>> {
        self.tx.subscribe()
    }

    /// Removes all tracked progress entries (used on service shutdown).
    pub fn clear(&self) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if tasks.is_empty() {
            return;
        }
        tasks.clear();
        self.publish_locked(&tasks);
    }

    fn mark_step(&self, paste_id: i64, token: u64, index: usize) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(tracker) = tasks.get_mut(&paste_id) else {
            return;
        };
        if tracker.token != token {
            return;
        }
        if tracker.mark_step(index) {
            self.publish_locked(&tasks);
        }
    }

    fn finish(&self, paste_id: i64, token: u64) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if tasks.get(&paste_id).is_some_and(|t| t.token == token) {
            tasks.remove(&paste_id);
            self.publish_locked(&tasks);
        }
    }

    fn publish_locked(&self, tasks: &BTreeMap<i64, TaskTracker>) {
        let entries: Vec<PasteSyncProgressEntry> = tasks
            .iter()
            .map(|(&paste_id, tracker)| PasteSyncProgressEntry {
                paste_id,
                progress: tracker.progress(),
            })
            .collect();
        let _ = self.tx.send_replace(Arc::new(entries));
    }
}

/// RAII handle for a single in-flight transfer tracked in [`PasteSyncProgressManager`].
pub struct ProgressGuard {
    manager: Arc<PasteSyncProgressManager>,
    paste_id: i64,
    token: u64,
    cleared: AtomicBool,
}

impl ProgressGuard {
    /// Marks step `index` as completed (idempotent for duplicate/retried step indices).
    pub fn mark_step(&self, index: usize) {
        if self.cleared.load(Ordering::Relaxed) {
            return;
        }
        self.manager.mark_step(self.paste_id, self.token, index);
    }

    /// Removes this transfer's progress entry immediately (idempotent).
    pub fn clear(&self) {
        if !self.cleared.swap(true, Ordering::SeqCst) {
            self.manager.finish(self.paste_id, self.token);
        }
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_deduplicated_steps_and_clears_on_drop() {
        let manager = Arc::new(PasteSyncProgressManager::new());
        assert!(manager.snapshot().is_empty());

        let guard = manager.start(42, 4);
        assert_eq!(
            manager.snapshot().as_slice(),
            &[PasteSyncProgressEntry {
                paste_id: 42,
                progress: 0.0,
            }]
        );

        guard.mark_step(0);
        // Duplicate step index and out-of-range index must not over-count.
        guard.mark_step(0);
        guard.mark_step(99);
        assert_eq!(
            manager.snapshot().as_slice(),
            &[PasteSyncProgressEntry {
                paste_id: 42,
                progress: 0.25,
            }]
        );

        guard.mark_step(2);
        guard.mark_step(1);
        guard.mark_step(3);
        assert_eq!(
            manager.snapshot().as_slice(),
            &[PasteSyncProgressEntry {
                paste_id: 42,
                progress: 1.0,
            }]
        );

        drop(guard);
        assert!(manager.snapshot().is_empty());
    }

    #[test]
    fn stale_guard_does_not_overwrite_or_clear_newer_transfer_for_same_paste() {
        let manager = Arc::new(PasteSyncProgressManager::new());
        let first = manager.start(7, 2);
        let second = manager.start(7, 4);

        // Stale guard actions must be ignored once replaced by a newer token.
        first.mark_step(0);
        assert_eq!(manager.snapshot()[0].progress, 0.0);
        drop(first);
        assert_eq!(manager.snapshot().len(), 1);

        second.mark_step(1);
        assert_eq!(manager.snapshot()[0].progress, 0.25);
        second.clear();
        assert!(manager.snapshot().is_empty());
    }
}
