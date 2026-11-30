//! Serialized paste/copy command dispatcher for the Linux GTK4 shell.
//!
//! Calls `AppHost::paste_selected` off the GTK main thread, prevents overlapping dispatches,
//! supports ordered sequential multi-selection paste (`1000 ms` intervals matching Kotlin
//! `hideSearchWindowAndPaste`), and degrades cleanly to manual Ctrl+V paste (or surfaces
//! `PasteboardUnavailable` when no Wayland data-control or X11 display is reachable).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crosspaste_ui_core::{AppHost, PasteWriteMode, PasteWriteOutcome, UiError};

/// Delay between consecutive items in a Shift+click ordered multi-paste (Kotlin `1000.milliseconds`).
pub const MULTI_PASTE_INTERVAL: Duration = Duration::from_millis(1000);

/// Outcome of a paste command initiated from the history strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteDispatchResult {
    /// Item(s) written to the system clipboard; user presses Ctrl+V in the target app.
    CopiedManualPasteRequired { paste_id: i64, count: usize },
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
        self.perform_paste_sequence_with_interval(
            host,
            vec![paste_id],
            mode,
            MULTI_PASTE_INTERVAL,
            on_complete,
        )
    }

    /// Dispatches an ordered single- or multi-item paste sequence (`1000 ms` between items).
    pub fn perform_paste_sequence<H, C>(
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
        self.perform_paste_sequence_with_interval(
            host,
            paste_ids,
            mode,
            MULTI_PASTE_INTERVAL,
            on_complete,
        )
    }

    fn perform_paste_sequence_with_interval<H, C>(
        &self,
        host: Arc<H>,
        paste_ids: Vec<i64>,
        mode: PasteWriteMode,
        interval: Duration,
        on_complete: C,
    ) -> bool
    where
        H: PasteHost,
        C: FnOnce(PasteDispatchResult) + Send + 'static,
    {
        if paste_ids.is_empty() {
            return false;
        }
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
                let mut pasted_count = 0usize;
                let mut last_paste_id = paste_ids[0];
                let mut final_error: Option<PasteDispatchResult> = None;

                for (idx, paste_id) in paste_ids.into_iter().enumerate() {
                    if idx > 0 && !interval.is_zero() {
                        std::thread::sleep(interval);
                    }
                    match host.paste_selected(paste_id, mode) {
                        Ok(outcome) if outcome.written_to_clipboard => {
                            pasted_count += 1;
                            last_paste_id = outcome.paste_id;
                        }
                        Ok(_) => {
                            final_error = Some(PasteDispatchResult::Failed {
                                message: "Failed to write item to the system clipboard.".into(),
                            });
                            break;
                        }
                        Err(UiError::PasteboardUnavailable) => {
                            final_error = Some(PasteDispatchResult::PasteboardUnavailable {
                                message: "System clipboard is unavailable in this session (no Wayland data-control or X11 display reachable).".into(),
                            });
                            break;
                        }
                        Err(err) => {
                            final_error = Some(PasteDispatchResult::Failed {
                                message: err.to_string(),
                            });
                            break;
                        }
                    }
                }

                let result = final_error.unwrap_or(PasteDispatchResult::CopiedManualPasteRequired {
                    paste_id: last_paste_id,
                    count: pasted_count,
                });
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
                count: 1,
            }
        );
        assert!(!controller.is_in_flight());
    }

    #[test]
    fn sequence_pastes_in_exact_order() {
        let controller = PasteActionController::new();
        let host = Arc::new(FakePasteHost::new(Ok(PasteWriteOutcome {
            paste_id: 0,
            written_to_clipboard: true,
            ready_to_paste: true,
        })));
        let (tx, rx) = mpsc::channel();
        assert!(controller.perform_paste_sequence_with_interval(
            host.clone(),
            vec![10, 30, 20],
            PasteWriteMode::Default,
            Duration::from_millis(5),
            move |res| {
                let _ = tx.send(res);
            },
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: 20,
                count: 3,
            }
        );
        assert_eq!(*host.recorded.lock().unwrap(), vec![10, 30, 20]);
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
