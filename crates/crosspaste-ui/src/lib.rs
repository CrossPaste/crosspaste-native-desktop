//! Minimal Slint desktop UI for CrossPaste (Phase 7 skeleton).
//!
//! This crate intentionally has no dependency on storage, networking, or platform capture:
//! it communicates with `crosspaste-app` exclusively through [`PasteUiBackend`].

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};

slint::include_modules!();

/// Default maximum number of paste rows shown in the list.
pub const DEFAULT_LIST_LIMIT: usize = 100;

/// Fallback polling interval so remote sync updates also appear promptly even without a
/// dedicated DAO notification hook.
const REFRESH_POLL_INTERVAL: Duration = Duration::from_millis(1500);

/// Display model for one clipboard row, produced by `crosspaste-app` queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteRow {
    pub id: i64,
    pub preview: String,
    pub type_label: String,
    pub source: String,
    pub remote: bool,
    pub loading: bool,
}

/// Query and command boundary between `crosspaste-ui` and `crosspaste-app`.
pub trait PasteUiBackend: Send + Sync + 'static {
    /// Lists recent or matching pastes. An empty `query` returns the newest items.
    fn search_pastes(&self, query: &str, limit: usize) -> Result<Vec<PasteRow>, String>;

    /// Writes the selected paste back to the system clipboard.
    /// Returns `Ok(true)` when the clipboard was updated.
    fn select_paste(&self, id: i64) -> Result<bool, String>;

    /// Registers a callback invoked when the underlying paste list changes.
    fn subscribe_changes(&self, on_change: Box<dyn Fn() + Send + Sync>);
}

/// Startup options for the GUI window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiOptions {
    /// Start the window minimized (used when launched with `--minimize`, e.g. login autostart).
    pub minimize: bool,
}

/// Runs the minimal Slint main window until the user closes it.
pub fn run(
    backend: Arc<dyn PasteUiBackend>,
    options: UiOptions,
) -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    let model = Rc::new(VecModel::<PasteItemModel>::default());
    let row_ids = Rc::new(RefCell::new(Vec::<i64>::new()));
    let selected_paste_id = Rc::new(RefCell::new(None::<i64>));
    window.set_items(ModelRc::from(model.clone()));

    let refresh: Rc<dyn Fn(&str)> = {
        let backend = backend.clone();
        let model = model.clone();
        let row_ids = row_ids.clone();
        let selected_paste_id = selected_paste_id.clone();
        let weak = window.as_weak();
        Rc::new(move |query: &str| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match backend.search_pastes(query, DEFAULT_LIST_LIMIT) {
                Ok(rows) => {
                    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
                    let items: Vec<PasteItemModel> = rows.into_iter().map(to_slint_item).collect();
                    let selected_idx = selected_paste_id
                        .borrow()
                        .and_then(|id| ids.iter().position(|row_id| *row_id == id))
                        .and_then(|idx| i32::try_from(idx).ok())
                        .unwrap_or(-1);
                    *row_ids.borrow_mut() = ids;
                    model.set_vec(items);
                    window.set_selected_index(selected_idx);
                }
                Err(error) => {
                    window.set_status_text(SharedString::from(format!(
                        "Failed to load clipboard items: {error}"
                    )));
                }
            }
        })
    };

    {
        let refresh = refresh.clone();
        let weak = window.as_weak();
        window.on_reload_items(move || {
            if let Some(window) = weak.upgrade() {
                let query = window.get_search_query();
                refresh(query.as_str());
            }
        });
    }

    {
        let refresh = refresh.clone();
        window.on_search_changed(move |query| {
            refresh(query.as_str());
        });
    }

    {
        let refresh = refresh.clone();
        let weak = window.as_weak();
        window.on_refresh_requested(move || {
            if let Some(window) = weak.upgrade() {
                let query = window.get_search_query();
                refresh(query.as_str());
                window.set_status_text(SharedString::from("Refreshed clipboard history"));
            }
        });
    }

    {
        let backend = backend.clone();
        let row_ids = row_ids.clone();
        let selected_paste_id = selected_paste_id.clone();
        let weak = window.as_weak();
        window.on_select_index(move |idx| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(paste_id) = usize::try_from(idx)
                .ok()
                .and_then(|index| row_ids.borrow().get(index).copied())
            else {
                return;
            };
            match backend.select_paste(paste_id) {
                Ok(true) => {
                    *selected_paste_id.borrow_mut() = Some(paste_id);
                    window.set_selected_index(idx);
                    window.set_status_text(SharedString::from(format!(
                        "Copied item #{paste_id} to clipboard"
                    )));
                }
                Ok(false) => {
                    window.set_status_text(SharedString::from(format!(
                        "Could not write item #{paste_id} to clipboard"
                    )));
                }
                Err(error) => {
                    window.set_status_text(SharedString::from(format!(
                        "Failed to copy item #{paste_id}: {error}"
                    )));
                }
            }
        });
    }

    // Push notifications from local capture release.
    {
        let weak = window.as_weak();
        backend.subscribe_changes(Box::new(move || {
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak.upgrade() {
                    window.invoke_reload_items();
                }
            });
        }));
    }

    // Periodic fallback refresh so remotely synced pastes also show up while the window is open.
    let poll_timer = Timer::default();
    {
        let weak = window.as_weak();
        poll_timer.start(TimerMode::Repeated, REFRESH_POLL_INTERVAL, move || {
            if let Some(window) = weak.upgrade()
                && window.window().is_visible()
                && !window.window().is_minimized()
            {
                window.invoke_reload_items();
            }
        });
    }

    // Initial load.
    refresh("");

    if options.minimize {
        window.window().set_minimized(true);
    }

    window.run()
}

fn to_slint_item(row: PasteRow) -> PasteItemModel {
    PasteItemModel {
        preview: SharedString::from(row.preview),
        type_label: SharedString::from(row.type_label),
        source: SharedString::from(row.source),
        remote: row.remote,
        loading: row.loading,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_paste_row_to_slint_model() {
        let model = to_slint_item(PasteRow {
            id: 42,
            preview: "hello world".into(),
            type_label: "Text".into(),
            source: "Safari".into(),
            remote: true,
            loading: false,
        });
        assert_eq!(model.preview.as_str(), "hello world");
        assert_eq!(model.type_label.as_str(), "Text");
        assert_eq!(model.source.as_str(), "Safari");
        assert!(model.remote);
        assert!(!model.loading);
    }
}
