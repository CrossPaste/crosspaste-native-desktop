//! Serialized paste/copy command dispatcher for the Linux GTK4 shell.
//!
//! Calls `AppHost::paste_selected` off the GTK main thread, prevents overlapping dispatches,
//! and degrades cleanly to manual Ctrl+V paste (or surfaces `PasteboardUnavailable` when no
//! Wayland data-control or X11 display is reachable).
//!
//! In manual-paste sessions (where CrossPaste cannot synthesize Ctrl+V into the target app
//! between items), multi-selection requests copy only the first selected item and report the
//! skipped count so earlier items are never silently overwritten on the system clipboard.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crosspaste_ui_core::{AppHost, PasteWriteMode, PasteWriteOutcome, UiError};

/// Outcome of a paste command initiated from the history strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteDispatchResult {
    /// Item was written to the system clipboard; user presses Ctrl+V in the target app.
    /// When `skipped_multi_count > 0`, the user had multiple cards selected in a manual-paste
    /// session, so only the first item was copied to avoid silently overwriting it.
    CopiedManualPasteRequired {
        paste_id: i64,
        skipped_multi_count: usize,
    },
    /// Linux clipboard adapter is unavailable in this session.
    PasteboardUnavailable { message: String },
    /// Another error occurred while writing the selected item.
    Failed { message: String },
}

/// Abstract paste host implemented by [`AppHost`].
pub trait PasteHost: Send + Sync + 'static {
    fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError>;
}

impl PasteHost for AppHost {
    fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError> {
        AppHost::paste_selected(self, paste_id, mode)
    }
}

/// Coordinates off-UI-thread paste execution with a single in-flight guard.
#[derive(Default)]
pub struct PasteActionController {
    in_flight: Arc<AtomicBool>,
}

impl PasteActionController {
    pub fn new() -> Self {
        Self {
            in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Dispatches a single-item paste command on a background thread.
    /// Returns `false` if another paste is already in flight.
    pub fn perform_paste<H, C>(
        &self,
        host: Arc<H>,
        paste_id: i64,
        mode: PasteWriteMode,
        on_complete: C,
    ) -> bool
    where
        H: PasteHost,
        C: FnOnce(PasteDispatchResult) + Send + 'static,
    {
        self.perform_manual_paste(host, vec![paste_id], mode, on_complete)
    }

    /// Dispatches a manual-paste clipboard copy for one or more selected items.
    ///
    /// Because manual-paste Linux sessions cannot inject Ctrl+V between items, copying multiple
    /// items sequentially would overwrite earlier ones before the user can paste. When multiple
    /// items are selected, only the first item is copied and `skipped_multi_count` is reported.
    pub fn perform_manual_paste<H, C>(
        &self,
        host: Arc<H>,
        paste_ids: Vec<i64>,
        mode: PasteWriteMode,
        on_complete: C,
    ) -> bool
    where
        H: PasteHost,
        C: FnOnce(PasteDispatchResult) + Send + 'static,
    {
        let Some(&first_id) = paste_ids.first() else {
            return false;
        };
        let skipped_multi_count = paste_ids.len().saturating_sub(1);

        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }

        let in_flight = self.in_flight.clone();
        std::thread::Builder::new()
            .name("crosspaste-paste-action".into())
            .spawn(move || {
                let result = match host.paste_selected(first_id, mode) {
                    Ok(outcome) if outcome.written_to_clipboard => {
                        PasteDispatchResult::CopiedManualPasteRequired {
                            paste_id: outcome.paste_id,
                            skipped_multi_count,
                        }
                    }
                    Ok(_) => PasteDispatchResult::Failed {
                        message: "Failed to write item to the system clipboard.".into(),
                    },
                    Err(UiError::PasteboardUnavailable) => {
                        PasteDispatchResult::PasteboardUnavailable {
                            message: "System clipboard is unavailable in this session (no Wayland data-control or X11 display reachable).".into(),
                        }
                    }
                    Err(err) => PasteDispatchResult::Failed {
                        message: err.to_string(),
                    },
                };
                in_flight.store(false, Ordering::Release);
                on_complete(result);
            })
            .expect("failed to spawn CrossPaste paste action thread");

        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use super::*;

    struct FakePasteHost {
        result: Result<PasteWriteOutcome, UiError>,
        recorded: Mutex<Vec<i64>>,
    }

    impl FakePasteHost {
        fn new(result: Result<PasteWriteOutcome, UiError>) -> Self {
            Self {
                result,
                recorded: Mutex::new(Vec::new()),
            }
        }
    }

    impl PasteHost for FakePasteHost {
        fn paste_selected(
            &self,
            paste_id: i64,
            _mode: PasteWriteMode,
        ) -> Result<PasteWriteOutcome, UiError> {
            self.recorded.lock().unwrap().push(paste_id);
            self.result.clone().map(|mut out| {
                out.paste_id = paste_id;
                out
            })
        }
    }

    #[test]
    fn maps_successful_write_to_manual_paste_fallback() {
        let controller = PasteActionController::new();
        let host = Arc::new(FakePasteHost::new(Ok(PasteWriteOutcome {
            paste_id: 7,
            written_to_clipboard: true,
            ready_to_paste: true,
        })));
        let (tx, rx) = mpsc::channel();
        assert!(
            controller.perform_paste(host, 7, PasteWriteMode::Default, move |res| {
                let _ = tx.send(res);
            })
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: 7,
                skipped_multi_count: 0,
            }
        );
        assert!(!controller.is_in_flight());
    }

    #[test]
    fn manual_multi_paste_copies_first_without_overwriting_and_reports_skipped() {
        let controller = PasteActionController::new();
        let host = Arc::new(FakePasteHost::new(Ok(PasteWriteOutcome {
            paste_id: 0,
            written_to_clipboard: true,
            ready_to_paste: true,
        })));
        let (tx, rx) = mpsc::channel();
        assert!(controller.perform_manual_paste(
            host.clone(),
            vec![10, 30, 20],
            PasteWriteMode::Default,
            move |res| {
                let _ = tx.send(res);
            },
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: 10,
                skipped_multi_count: 2,
            }
        );
        // Must only write the first item so clipboard is never silently overwritten.
        assert_eq!(*host.recorded.lock().unwrap(), vec![10]);
    }

    #[test]
    fn maps_pasteboard_unavailable_cleanly() {
        let controller = PasteActionController::new();
        let host = Arc::new(FakePasteHost::new(Err(UiError::PasteboardUnavailable)));
        let (tx, rx) = mpsc::channel();
        assert!(
            controller.perform_paste(host, 9, PasteWriteMode::PrimaryOnly, move |res| {
                let _ = tx.send(res);
            })
        );
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::PasteboardUnavailable { .. }
        ));
    }
}
