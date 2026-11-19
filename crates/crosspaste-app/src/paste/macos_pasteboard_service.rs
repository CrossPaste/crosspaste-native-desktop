//! Port of Kotlin `MacosPasteboardService`, the capture half: poll the change count every
//! 280 ms, decide whether a change is recorded (not CrossPaste's own write, not a password
//! manager's secret, not content from before launch, not an excluded source), read it whole,
//! and hand it to the consumer.
//!
//! The logic runs against any [`Pasteboard`]; only the macOS reader exists so far. Not yet:
//! writing the pasteboard (and so the ownership check against our own last write), the
//! Universal Clipboard notice and sync-target narrowing (with the UI and auto-sync), sound,
//! saving the source app's icon when its name is looked up (Kotlin's `saveImagePathByApp`,
//! with source icons), and saving `lastPasteboardChangeCount` on stop (config writes).

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::app_info::APP_NAME;
use crosspaste_platform::pasteboard::{Pasteboard, PasteboardContents, RemoteSource};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use tracing::{debug, error, info, warn};

use super::PasteSourceContext;
use super::source_exclusion::DesktopSourceExclusionService;
use super::transferable_consumer::TransferableConsumer;

const POLL_INTERVAL: Duration = Duration::from_millis(280);
/// The source lookup takes at least this long, so the activation that came with the copy has
/// settled (Kotlin `ensureMinExecutionTime(20)`).
const MIN_SOURCE_LOOKUP: Duration = Duration::from_millis(20);
/// The read retries an empty pasteboard from this wait, doubling, for at most the budget below
/// (Kotlin `exponentialBackoffUntilValid(20, 1000)`).
const READ_RETRY_INITIAL: Duration = Duration::from_millis(20);
const READ_RETRY_BUDGET: Duration = Duration::from_millis(1000);

/// The pasteboard settings of `appConfig.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardConfig {
    pub enable_skip_pre_launch_pasteboard_content: bool,
    pub last_pasteboard_change_count: i64,
}

pub struct MacosPasteboardService {
    pasteboard: Arc<dyn Pasteboard>,
    consumer: Arc<TransferableConsumer>,
    source_exclusion: DesktopSourceExclusionService,
    config: PasteboardConfig,
    change_count: AtomicI64,
    job: Mutex<Option<JoinHandle<()>>>,
}

/// Runs a pasteboard call on the blocking pool: AppKit can wait on the window server.
async fn blocking<T: Send + 'static>(
    pasteboard: &Arc<dyn Pasteboard>,
    call: impl FnOnce(&dyn Pasteboard) -> T + Send + 'static,
) -> T {
    let pasteboard = pasteboard.clone();
    tokio::task::spawn_blocking(move || call(pasteboard.as_ref()))
        .await
        .expect("pasteboard call panicked")
}

/// Kotlin `ControlUtils.exponentialBackoffUntilValid`: retries `action` with doubling waits
/// until it gives a value or `budget` of real time (the action's included) is spent.
async fn exponential_backoff_until_some<T, F, Fut>(
    initial: Duration,
    budget: Duration,
    mut action: F,
) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let start = Instant::now();
    let mut result = action().await;
    let mut waiting = initial;
    while result.is_none() {
        let Some(remaining) = budget.checked_sub(start.elapsed()).filter(|r| !r.is_zero()) else {
            break;
        };
        sleep(waiting.min(remaining)).await;
        waiting *= 2;
        result = action().await;
    }
    result
}

/// Keeps a read only if no other write landed while it ran: the source and concealed checks
/// made before the read describe only the content at `change_count`, and a write in between
/// can mix two contents. The next poll reads the new count whole, with its own source.
pub async fn read_unchanged_snapshot<T, Fut>(
    change_count: i64,
    read_change_count: impl Future<Output = i64>,
    read: Fut,
) -> Option<T>
where
    Fut: Future<Output = Option<T>>,
{
    let snapshot = read.await?;
    let change_count_now = read_change_count.await;
    if change_count_now != change_count {
        warn!(
            "Discarding pasteboard snapshot at change count {change_count}: it moved to \
             {change_count_now} during the read"
        );
        return None;
    }
    Some(snapshot)
}

impl MacosPasteboardService {
    pub fn new(
        pasteboard: Arc<dyn Pasteboard>,
        consumer: Arc<TransferableConsumer>,
        source_exclusion: DesktopSourceExclusionService,
        config: PasteboardConfig,
    ) -> Self {
        Self {
            pasteboard,
            consumer,
            source_exclusion,
            change_count: AtomicI64::new(config.last_pasteboard_change_count),
            config,
            job: Mutex::new(None),
        }
    }

    pub fn start(self: &Arc<Self>) {
        let mut job = self.job.lock().unwrap();
        if job.as_ref().is_none_or(JoinHandle::is_finished) {
            *job = Some(tokio::spawn(self.clone().run()));
        }
    }

    pub fn stop(&self) {
        if let Some(job) = self.job.lock().unwrap().take() {
            job.abort();
        }
    }

    async fn run(self: Arc<Self>) {
        let mut first_read = true;
        loop {
            // Each poll runs as its own task, so a panic in it (an AppKit call or the code
            // around it) is logged and the next poll still runs, as Kotlin's `runCatching`
            // around each poll does. A capture runs on its own; the poll only waits for the
            // decision.
            let service = self.clone();
            match tokio::spawn(async move { service.poll_pasteboard(first_read).await }).await {
                Ok(_) => first_read = false,
                Err(e) => error!("Failed to poll the pasteboard: {e}"),
            }
            sleep(POLL_INTERVAL).await;
        }
    }

    /// One poll of the change count. Returns the capture it started, if any.
    async fn poll_pasteboard(&self, first_read: bool) -> Option<JoinHandle<()>> {
        let known = self.change_count.load(Ordering::Relaxed);
        let change = blocking(&self.pasteboard, move |p| p.change(known)).await;
        if change.change_count == known {
            return None;
        }
        info!(
            "currentChangeCount {} changeCount {known}",
            change.change_count
        );
        let first_change = first_read && known == self.config.last_pasteboard_change_count;
        self.change_count
            .store(change.change_count, Ordering::Relaxed);

        if change.remote == RemoteSource::UniversalClipboard {
            debug!("Universal Clipboard content");
        }
        if first_change && self.config.enable_skip_pre_launch_pasteboard_content {
            debug!("Ignoring prior pasteboard");
            None
        } else if change.from_crosspaste {
            debug!("Ignoring crosspaste change");
            None
        } else if change.concealed {
            debug!("Ignoring concealed pasteboard content");
            None
        } else {
            self.consume_change(change.change_count, first_change).await
        }
    }

    async fn consume_change(
        &self,
        expected_change_count: i64,
        first_change: bool,
    ) -> Option<JoinHandle<()>> {
        let source = self.resolve_source(first_change).await;
        if self.source_exclusion.is_excluded(source.as_deref()) {
            debug!("Ignoring excluded source: {source:?}");
            return None;
        }

        let contents: PasteboardContents = read_unchanged_snapshot(
            expected_change_count,
            blocking(&self.pasteboard, |p| p.change_count()),
            exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || {
                blocking(&self.pasteboard, |p| p.read())
            }),
        )
        .await?;

        let consumer = self.consumer.clone();
        let context = PasteSourceContext {
            source,
            remote: false,
        };
        Some(tokio::task::spawn_blocking(move || {
            if let Err(e) = consumer.consume(&contents, context) {
                error!("Failed to consume pasteboard contents: {e}");
            }
        }))
    }

    async fn resolve_source(&self, first_change: bool) -> Option<String> {
        let start = Instant::now();
        let source = blocking(&self.pasteboard, |p| p.active_app_name()).await;
        if let Some(remaining) = MIN_SOURCE_LOOKUP.checked_sub(start.elapsed()) {
            sleep(remaining).await;
        }
        // CrossPaste in front on the first read is the app that was just launched, not the
        // content's source (crosspaste-desktop#1874).
        if first_change && source.as_deref() == Some(APP_NAME) {
            None
        } else {
            source
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::PasteItem;
    use crosspaste_platform::pasteboard::{PasteboardChange, Representation};
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::plugin::process_plugin::process_plugins;
    use crate::paste::plugin::type_plugin::{FilePluginDependencies, type_plugins};

    #[derive(Default)]
    struct FakePasteboard {
        state: StdMutex<FakeState>,
    }

    #[derive(Default)]
    struct FakeState {
        change_count: i64,
        concealed: bool,
        from_crosspaste: bool,
        contents: Option<PasteboardContents>,
        app: Option<String>,
        /// Writes that land while the content is read.
        writes_during_read: i64,
        /// The next change lookup panics.
        panic_once: bool,
    }

    impl FakePasteboard {
        fn copy(&self, text: &str) {
            let mut state = self.state.lock().unwrap();
            state.change_count += 1;
            state.contents = Some(PasteboardContents {
                representations: vec![Representation::Text(text.into())],
            });
        }
    }

    impl Pasteboard for FakePasteboard {
        fn change_count(&self) -> i64 {
            self.state.lock().unwrap().change_count
        }

        fn change(&self, known: i64) -> PasteboardChange {
            let mut state = self.state.lock().unwrap();
            if std::mem::take(&mut state.panic_once) {
                drop(state);
                panic!("change lookup failed");
            }
            let moved = state.change_count != known;
            PasteboardChange {
                change_count: state.change_count,
                remote: RemoteSource::Local,
                from_crosspaste: moved && state.from_crosspaste,
                concealed: moved && state.concealed,
            }
        }

        fn read(&self) -> Option<PasteboardContents> {
            let mut state = self.state.lock().unwrap();
            state.change_count += state.writes_during_read;
            state.contents.clone()
        }

        fn active_app_name(&self) -> Option<String> {
            self.state.lock().unwrap().app.clone()
        }
    }

    struct Fixture {
        pasteboard: Arc<FakePasteboard>,
        dao: Arc<SqlPasteDao>,
        service: Arc<MacosPasteboardService>,
    }

    fn fixture(config: PasteboardConfig, exclusions: &str) -> Fixture {
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "test-instance".into(),
            app_version: "1.0.0".into(),
            app_revision: "abc".into(),
            user_name: "testUser".into(),
            pairing_version: None,
        };
        let storage = Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-test-unused-storage"),
        ));
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage.clone()),
        ));
        let consumer = Arc::new(TransferableConsumer::new(
            "test-instance".into(),
            dao.clone(),
            release,
            type_plugins(FilePluginDependencies {
                app_instance_id: "test-instance".into(),
                max_backup_file_size: 32,
                user_data_path_provider: storage,
                image_writer: crate::paste::system_image_writer(),
            }),
        ));
        let pasteboard = Arc::new(FakePasteboard::default());
        let service = Arc::new(MacosPasteboardService::new(
            pasteboard.clone(),
            consumer,
            DesktopSourceExclusionService::new(exclusions, "[]"),
            config,
        ));
        Fixture {
            pasteboard,
            dao,
            service,
        }
    }

    const RECORD_PRE_LAUNCH: PasteboardConfig = PasteboardConfig {
        enable_skip_pre_launch_pasteboard_content: false,
        last_pasteboard_change_count: -1,
    };

    async fn poll(fixture: &Fixture, first_read: bool) -> bool {
        match fixture.service.poll_pasteboard(first_read).await {
            Some(capture) => {
                capture.await.unwrap();
                true
            }
            None => false,
        }
    }

    fn texts(fixture: &Fixture) -> Vec<String> {
        fixture
            .dao
            .get_paste_data_list(10)
            .unwrap()
            .into_iter()
            .filter_map(|p| match p.paste_appear_item {
                Some(PasteItem::Text(t)) => Some(t.text),
                _ => None,
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_is_recorded_once_with_its_source() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.state.lock().unwrap().app = Some("Notes".into());
        fixture.pasteboard.copy("hello");
        assert!(poll(&fixture, false).await);
        assert!(!poll(&fixture, false).await, "unchanged count");
        let rows = fixture.dao.get_paste_data_list(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source.as_deref(), Some("Notes"));
        assert_eq!(texts(&fixture), ["hello"]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_content_from_before_launch_is_skipped_when_configured() {
        let fixture = fixture(
            PasteboardConfig {
                enable_skip_pre_launch_pasteboard_content: true,
                last_pasteboard_change_count: -1,
            },
            "[]",
        );
        fixture.pasteboard.copy("before launch");
        assert!(!poll(&fixture, true).await);
        fixture.pasteboard.copy("after launch");
        assert!(poll(&fixture, false).await);
        assert_eq!(texts(&fixture), ["after launch"]);
    }

    #[tokio::test(start_paused = true)]
    async fn crosspaste_in_front_on_the_first_read_is_not_the_source() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.state.lock().unwrap().app = Some(APP_NAME.into());
        fixture.pasteboard.copy("first");
        assert!(poll(&fixture, true).await);
        fixture.pasteboard.copy("second");
        assert!(poll(&fixture, false).await);
        let sources: Vec<Option<String>> = fixture
            .dao
            .get_paste_data_list(10)
            .unwrap()
            .into_iter()
            .map(|p| p.source)
            .collect();
        assert!(sources.contains(&None));
        assert!(sources.contains(&Some(APP_NAME.into())));
    }

    #[tokio::test(start_paused = true)]
    async fn own_writes_secrets_and_excluded_sources_are_not_recorded() {
        let fixture = fixture(RECORD_PRE_LAUNCH, r#"["1Password"]"#);
        fixture.pasteboard.state.lock().unwrap().from_crosspaste = true;
        fixture.pasteboard.copy("ours");
        assert!(!poll(&fixture, false).await);
        {
            let mut state = fixture.pasteboard.state.lock().unwrap();
            state.from_crosspaste = false;
            state.concealed = true;
        }
        fixture.pasteboard.copy("secret");
        assert!(!poll(&fixture, false).await);
        {
            let mut state = fixture.pasteboard.state.lock().unwrap();
            state.concealed = false;
            state.app = Some("1Password".into());
        }
        fixture.pasteboard.copy("from an excluded app");
        assert!(!poll(&fixture, false).await);
        assert!(texts(&fixture).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_that_a_write_overtook_is_discarded_and_the_next_poll_records_it() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.copy("mixed");
        fixture.pasteboard.state.lock().unwrap().writes_during_read = 1;
        assert!(!poll(&fixture, false).await);
        fixture.pasteboard.state.lock().unwrap().writes_during_read = 0;
        assert!(poll(&fixture, false).await);
        assert_eq!(texts(&fixture), ["mixed"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_pasteboard_is_retried_within_the_budget() {
        let calls = Arc::new(StdMutex::new(0));
        let counter = calls.clone();
        let result = exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || {
            let counter = counter.clone();
            async move {
                let mut calls = counter.lock().unwrap();
                *calls += 1;
                (*calls == 3).then_some("content")
            }
        })
        .await;
        assert_eq!(result, Some("content"));
        let start = Instant::now();
        let never: Option<()> =
            exponential_backoff_until_some(READ_RETRY_INITIAL, READ_RETRY_BUDGET, || async {
                None
            })
            .await;
        assert_eq!(never, None);
        assert_eq!(start.elapsed(), READ_RETRY_BUDGET);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_poll_is_logged_and_polling_goes_on() {
        let fixture = fixture(RECORD_PRE_LAUNCH, "[]");
        fixture.pasteboard.state.lock().unwrap().panic_once = true;
        fixture.pasteboard.copy("after a failed poll");
        fixture.service.start();
        let mut recorded = Vec::new();
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            recorded = texts(&fixture);
            if !recorded.is_empty() {
                break;
            }
        }
        fixture.service.stop();
        assert!(!fixture.pasteboard.state.lock().unwrap().panic_once);
        assert_eq!(recorded, ["after a failed poll"]);
    }
}
