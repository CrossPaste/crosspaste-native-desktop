use std::sync::{Arc, Mutex};

use crosspaste_app::paste::plugin::type_plugin::PasteWriteScope;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostOptions, SingleInstanceBootstrap};

use crate::error::UiError;
use crate::history::{HistoryListener, HistoryService, SubscriptionHandle};
use crate::model::{HistoryQuery, HistorySnapshot, PasteWriteMode, PasteWriteOutcome, SyncStatus};

/// Long-lived in-process GUI application host.
///
/// Wraps [`ServiceHost`] (which owns the Tokio runtime, SQLite database, single-instance lock,
/// and background services) and exposes the minimal presentation API for native desktop shells:
/// lifecycle start/stop, bounded history/search queries and subscriptions, and clipboard
/// write/paste commands.
///
/// Must be started and shut down outside a Tokio runtime thread.
pub struct AppHost {
    sync_status: SyncStatus,
    app_instance_id: String,
    history: Mutex<Option<Arc<HistoryService>>>,
    service_host: Mutex<Option<ServiceHost>>,
}

impl AppHost {
    /// Acquires `app.lock`, bootstraps CrossPaste, opens SQLite, and starts services in
    /// [`LaunchMode::Gui`].
    pub fn start() -> Result<Self, UiError> {
        let service_host = ServiceHost::start(LaunchMode::Gui)?;
        Self::from_service_host(service_host)
    }

    /// Starts a host from an already-bootstrapped [`SingleInstanceBootstrap`] with explicit
    /// [`ServiceHostOptions`]. Primarily used by tests and custom embedding harnesses.
    pub fn start_with_single_instance(
        single: SingleInstanceBootstrap,
        options: ServiceHostOptions,
    ) -> Result<Self, UiError> {
        let service_host = ServiceHost::start_with_options(LaunchMode::Gui, single, options)?;
        Self::from_service_host(service_host)
    }

    fn from_service_host(service_host: ServiceHost) -> Result<Self, UiError> {
        let sync_status = SyncStatus::from(service_host.sync_state());
        let app_instance_id = service_host.app_instance_id().to_owned();
        let app = service_host.app().ok_or(UiError::HostStopped)?;
        let runtime = service_host.runtime_handle().ok_or(UiError::HostStopped)?;
        let history = Arc::new(HistoryService::new(app.paste_dao().clone(), runtime));
        Ok(Self {
            sync_status,
            app_instance_id,
            history: Mutex::new(Some(history)),
            service_host: Mutex::new(Some(service_host)),
        })
    }

    pub fn sync_status(&self) -> SyncStatus {
        self.sync_status.clone()
    }

    pub fn app_instance_id(&self) -> &str {
        &self.app_instance_id
    }

    pub fn is_running(&self) -> bool {
        self.service_host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(ServiceHost::is_running)
    }

    /// Executes a one-shot bounded history or search query using `(created_at_ms, id)` pagination.
    pub fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        let history = self.history_service()?;
        history.query_page(query)
    }

    /// Subscribes to live, watch-coalesced snapshots of the bounded history window.
    ///
    /// Dropping or calling [`SubscriptionHandle::cancel`] stops delivery and releases `listener`.
    pub fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<SubscriptionHandle, UiError> {
        let history = self.history_service()?;
        history.subscribe(initial_query, listener)
    }

    /// Writes the selected paste to the system clipboard (marked `local_only` so CrossPaste does
    /// not re-capture its own write). When `update_create_time` is `true`, the item's timestamp
    /// is bumped to the top of history.
    pub fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError> {
        let (paste_dao, pasteboard, runtime) = {
            let guard = self
                .service_host
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.paste_dao().clone(),
                app.pasteboard_service().cloned(),
                runtime,
            )
        };

        let paste = paste_dao
            .get_no_delete_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        let pasteboard = pasteboard.ok_or(UiError::PasteboardUnavailable)?;
        let scope = match mode {
            PasteWriteMode::Default => None,
            PasteWriteMode::PrimaryOnly => Some(PasteWriteScope::PrimaryCategory),
        };

        let written = runtime.block_on(pasteboard.try_write_pasteboard(&paste, true, scope));
        if !written {
            return Err(UiError::ClipboardWriteFailed(format!(
                "paste {paste_id} could not be written to the system clipboard"
            )));
        }

        if update_create_time {
            paste_dao.update_create_time(paste_id)?;
        }

        Ok(PasteWriteOutcome {
            paste_id,
            written_to_clipboard: true,
            ready_to_paste: true,
        })
    }

    /// Prepares the selected paste for immediate pasting from the history panel: writes it to the
    /// clipboard with `local_only = true` while keeping history order stable (`update_create_time
    /// = false`). On success, the native shell may close the panel, restore focus, and dispatch
    /// the paste keystroke (or leave it on the clipboard when Accessibility permission is absent).
    pub fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError> {
        self.copy_paste(paste_id, mode, false)
    }

    /// Cancels all remaining history subscriptions, stops application services, closes SQLite,
    /// and releases `app.lock`. Safe to call more than once.
    pub fn shutdown(&self) {
        if let Some(history) = self
            .history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            history.shutdown();
        }
        if let Some(mut host) = self
            .service_host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            host.shutdown();
        }
    }

    fn history_service(&self) -> Result<Arc<HistoryService>, UiError> {
        self.history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .cloned()
            .ok_or(UiError::HostStopped)
    }
}

impl Drop for AppHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use crosspaste_app::app_lock::AppLock;
    use crosspaste_app::bootstrap::Bootstrap;
    use crosspaste_app::config::AppConfig;
    use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state};
    use crosspaste_crypto::SecureKeyPair;

    use super::*;

    fn single_instance_for(dir: &Path, port: i32) -> SingleInstanceBootstrap {
        let mut app_lock = AppLock::new(dir);
        let state = app_lock.acquire_lock();
        assert!(state.acquired_lock, "expected to acquire test app.lock");
        let bootstrap = Bootstrap {
            user_dir: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            app_instance_id: "ui-core-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            config: AppConfig {
                port,
                enable_discovery: false,
                enable_pasteboard_listening: false,
                enable_auto_start_up: false,
                ..AppConfig::default()
            },
        };
        SingleInstanceBootstrap::from_parts(bootstrap, app_lock, state.first_launch)
    }

    fn start_test_host(dir: &Path, port: i32) -> AppHost {
        AppHost::start_with_single_instance(
            single_instance_for(dir, port),
            ServiceHostOptions {
                apply_launch_at_login: false,
            },
        )
        .expect("test AppHost should start")
    }

    #[test]
    fn app_host_starts_queries_and_shuts_down_releasing_subscriptions_and_lock() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);
        assert!(host.is_running());
        assert_eq!(host.app_instance_id(), "ui-core-test");
        assert!(matches!(host.sync_status(), SyncStatus::Running { port } if port != 0));

        // Insert a paste directly through the underlying DAO and verify query_history_page sees it.
        let paste_id = {
            let guard = host.service_host.lock().unwrap();
            let dao = guard.as_ref().unwrap().app().unwrap().paste_dao();
            let paste = PasteData {
                app_instance_id: "ui-core-test".into(),
                paste_type: PasteType::TEXT.code,
                create_time: 12345,
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "hello from ui-core".into(),
                    None,
                ))),
                ..Default::default()
            };
            dao.create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap()
        };

        let page = host
            .query_history_page(HistoryQuery {
                generation: 1,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, paste_id);
        assert_eq!(page.items[0].preview, "hello from ui-core");

        // Keep a subscription alive across shutdown and verify shutdown releases its listener.
        struct NoopListener(Mutex<usize>, Condvar);
        impl HistoryListener for NoopListener {
            fn on_snapshot(&self, _snapshot: HistorySnapshot) {
                let mut count = self.0.lock().unwrap();
                *count += 1;
                self.1.notify_all();
            }
        }
        let listener = Arc::new(NoopListener(Mutex::new(0), Condvar::new()));
        let weak_listener = Arc::downgrade(&listener);
        let _handle = host
            .subscribe_history(HistoryQuery::default(), listener.clone())
            .unwrap();
        {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut count = listener.0.lock().unwrap();
            while *count == 0 {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero());
                count = listener.1.wait_timeout(count, remaining).unwrap().0;
            }
        }
        drop(listener);

        host.shutdown();
        host.shutdown();
        assert!(!host.is_running());
        assert!(
            weak_listener.upgrade().is_none(),
            "AppHost::shutdown must cancel and release active subscription listeners"
        );
        assert!(matches!(
            host.query_history_page(HistoryQuery::default()),
            Err(UiError::HostStopped)
        ));

        // app.lock is released after shutdown.
        let mut next_lock = AppLock::new(dir.path());
        assert!(next_lock.acquire_lock().acquired_lock);
    }

    #[test]
    fn copy_paste_returns_not_found_for_missing_id() {
        let dir = tempfile::tempdir().unwrap();
        let host = start_test_host(dir.path(), 0);
        let err = host
            .paste_selected(999_999, PasteWriteMode::Default)
            .unwrap_err();
        assert_eq!(err, UiError::PasteNotFound { paste_id: 999_999 });
        host.shutdown();
    }
}
