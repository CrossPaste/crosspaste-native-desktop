use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_storage::paste::{PasteCursor, SqlPasteDao};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::warn;

use crate::error::UiError;
use crate::model::{HistoryCursor, HistoryQuery, HistorySnapshot, PasteCardViewModel};

const SUBSCRIPTION_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Callback interface for receiving coalesced [`HistorySnapshot`] updates.
///
/// Implementations must return promptly and must not block on locks owned by the presentation
/// layer. Native shells typically dispatch the received snapshot onto their UI main thread/actor.
pub trait HistoryListener: Send + Sync {
    fn on_snapshot(&self, snapshot: HistorySnapshot);
}

#[derive(Debug, Clone)]
pub(crate) struct HistoryPageResult {
    pub items: Vec<PasteCardViewModel>,
    pub next_cursor: Option<HistoryCursor>,
}

pub(crate) trait HistoryDataSource: Send + Sync {
    fn query_page(&self, query: &HistoryQuery) -> Result<HistoryPageResult, UiError>;
    fn subscribe_changes(&self) -> watch::Receiver<u64>;
}

pub(crate) struct DaoHistoryDataSource {
    dao: Arc<SqlPasteDao>,
}

impl DaoHistoryDataSource {
    pub(crate) fn new(dao: Arc<SqlPasteDao>) -> Self {
        Self { dao }
    }
}

impl HistoryDataSource for DaoHistoryDataSource {
    fn query_page(&self, query: &HistoryQuery) -> Result<HistoryPageResult, UiError> {
        let after = query.after.map(PasteCursor::from);
        let page = if query.is_unfiltered_recent() {
            self.dao
                .get_paste_data_page(query.effective_limit(), after)?
        } else {
            self.dao
                .search_paste_data_page(&query.to_paste_search(), after)?
        };
        let paths = self.dao.user_data_path_provider();
        let items = page
            .items
            .iter()
            .map(|paste| PasteCardViewModel::from_paste_data(paste, paths))
            .collect();
        Ok(HistoryPageResult {
            items,
            next_cursor: page.next_cursor.map(HistoryCursor::from),
        })
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.dao.subscribe_changes()
    }
}

#[derive(Default)]
struct PublishState {
    next_revision: u64,
    last_published_generation: u64,
}

struct SubscriptionState {
    cancelled: AtomicBool,
    cancel_tx: watch::Sender<bool>,
    query_tx: watch::Sender<HistoryQuery>,
    latest_generation: AtomicU64,
    snapshot_tx: watch::Sender<Option<HistorySnapshot>>,
    publish_state: Mutex<PublishState>,
}

impl SubscriptionState {
    fn new(initial_query: HistoryQuery) -> Self {
        let initial_gen = initial_query.generation;
        let (cancel_tx, _) = watch::channel(false);
        let (query_tx, _) = watch::channel(initial_query);
        let (snapshot_tx, _) = watch::channel(None);
        Self {
            cancelled: AtomicBool::new(false),
            cancel_tx,
            query_tx,
            latest_generation: AtomicU64::new(initial_gen),
            snapshot_tx,
            publish_state: Mutex::new(PublishState::default()),
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            let _ = self.cancel_tx.send_replace(true);
        }
    }

    fn set_query(&self, query: HistoryQuery) {
        if self.is_cancelled() {
            return;
        }
        let mut current = self.latest_generation.load(Ordering::Acquire);
        loop {
            if query.generation < current {
                return;
            }
            match self.latest_generation.compare_exchange_weak(
                current,
                query.generation,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
        let _ = self.query_tx.send_replace(query);
    }

    fn try_publish(&self, generation: u64, page: HistoryPageResult) -> bool {
        if self.is_cancelled() {
            return false;
        }
        if self.latest_generation.load(Ordering::Acquire) != generation {
            return false;
        }
        let mut publish = self
            .publish_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_cancelled()
            || self.latest_generation.load(Ordering::Acquire) != generation
            || generation < publish.last_published_generation
        {
            return false;
        }
        publish.next_revision = publish.next_revision.saturating_add(1);
        publish.last_published_generation = generation;
        let has_more = page.next_cursor.is_some();
        let snapshot = HistorySnapshot {
            revision: publish.next_revision,
            query_generation: generation,
            items: page.items,
            next_cursor: page.next_cursor,
            has_more,
        };
        let _ = self.snapshot_tx.send_replace(Some(snapshot));
        true
    }
}

/// Handle controlling a live history subscription.
///
/// Dropping or calling [`Self::cancel`] immediately stops delivery and releases the listener.
pub struct SubscriptionHandle {
    state: Arc<SubscriptionState>,
}

impl SubscriptionHandle {
    /// Replaces the active query for this subscription.
    ///
    /// Queries with a `generation` older than the latest accepted generation are ignored.
    pub fn set_query(&self, query: HistoryQuery) {
        self.state.set_query(query);
    }

    /// Cancels this subscription and stops further snapshot delivery. Safe to call more than once.
    pub fn cancel(&self) {
        self.state.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.is_cancelled()
    }
}

impl Drop for SubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) struct HistoryService {
    data_source: Arc<dyn HistoryDataSource>,
    runtime: Handle,
    host_cancel_tx: watch::Sender<bool>,
    one_shot_revision: AtomicU64,
    active_tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl HistoryService {
    pub(crate) fn new(dao: Arc<SqlPasteDao>, runtime: Handle) -> Self {
        Self::with_data_source(Arc::new(DaoHistoryDataSource::new(dao)), runtime)
    }

    pub(crate) fn with_data_source(
        data_source: Arc<dyn HistoryDataSource>,
        runtime: Handle,
    ) -> Self {
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            data_source,
            runtime,
            host_cancel_tx,
            one_shot_revision: AtomicU64::new(0),
            active_tasks: Mutex::new(Vec::new()),
        }
    }

    /// Executes a one-shot bounded history or search query with `(created_at_ms, id)` pagination.
    pub(crate) fn query_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        if *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }
        let page = self.data_source.query_page(&query)?;
        let revision = self
            .one_shot_revision
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let has_more = page.next_cursor.is_some();
        Ok(HistorySnapshot {
            revision,
            query_generation: query.generation,
            items: page.items,
            next_cursor: page.next_cursor,
            has_more,
        })
    }

    /// Starts a reactive, watch-coalesced history subscription that immediately delivers the
    /// initial snapshot and subsequent updates on database mutations or query changes.
    pub(crate) fn subscribe(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<SubscriptionHandle, UiError> {
        if *self.host_cancel_tx.borrow() {
            return Err(UiError::HostStopped);
        }

        let state = Arc::new(SubscriptionState::new(initial_query.clone()));
        let db_changes_rx = self.data_source.subscribe_changes();
        let host_cancel_rx = self.host_cancel_tx.subscribe();

        let producer_handle = self.runtime.spawn(run_producer(
            self.data_source.clone(),
            state.clone(),
            initial_query,
            db_changes_rx,
            host_cancel_rx.clone(),
        ));
        let delivery_handle =
            self.runtime
                .spawn(run_delivery(state.clone(), listener, host_cancel_rx));

        let mut tasks = self
            .active_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tasks.retain(|handle| !handle.is_finished());
        tasks.push(producer_handle);
        tasks.push(delivery_handle);

        Ok(SubscriptionHandle { state })
    }

    /// Cancels all active subscriptions and waits briefly for their tasks to exit and drop
    /// database/listener references. Must be called outside the Tokio runtime context (or via
    /// `AppHost::shutdown`).
    pub(crate) fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
        let handles: Vec<JoinHandle<()>> = {
            let mut tasks = self
                .active_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *tasks)
        };
        if handles.is_empty() {
            return;
        }
        let runtime = self.runtime.clone();
        runtime.block_on(async move {
            let _ = tokio::time::timeout(SUBSCRIPTION_SHUTDOWN_TIMEOUT, async {
                for handle in handles {
                    let _ = handle.await;
                }
            })
            .await;
        });
    }
}

async fn run_producer(
    data_source: Arc<dyn HistoryDataSource>,
    state: Arc<SubscriptionState>,
    mut current_query: HistoryQuery,
    mut db_changes_rx: watch::Receiver<u64>,
    mut host_cancel_rx: watch::Receiver<bool>,
) {
    let mut cancel_rx = state.cancel_tx.subscribe();
    let mut query_rx = state.query_tx.subscribe();
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<u64>();

    if state.is_cancelled() || *host_cancel_rx.borrow() {
        return;
    }

    // Mark current values seen before launching the initial query so changes arriving *during*
    // the initial query wake the select loop cleanly.
    let _ = *db_changes_rx.borrow_and_update();
    let _ = query_rx.borrow_and_update();

    spawn_query_task(
        data_source.clone(),
        state.clone(),
        host_cancel_rx.clone(),
        current_query.clone(),
        done_tx.clone(),
    );
    let mut in_flight_for_current_gen = true;
    let mut db_dirty = false;

    loop {
        if state.is_cancelled() || *host_cancel_rx.borrow() {
            break;
        }

        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    break;
                }
            }
            changed = host_cancel_rx.changed() => {
                if changed.is_err() || *host_cancel_rx.borrow() {
                    break;
                }
            }
            changed = query_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                current_query = query_rx.borrow_and_update().clone();
                db_dirty = false;
                // Launch the new generation immediately without waiting for a slow older query.
                spawn_query_task(
                    data_source.clone(),
                    state.clone(),
                    host_cancel_rx.clone(),
                    current_query.clone(),
                    done_tx.clone(),
                );
                in_flight_for_current_gen = true;
            }
            changed = db_changes_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let _ = *db_changes_rx.borrow_and_update();
                if in_flight_for_current_gen {
                    // Coalesce all database commits that arrive while a query is already running.
                    db_dirty = true;
                } else {
                    db_dirty = false;
                    spawn_query_task(
                        data_source.clone(),
                        state.clone(),
                        host_cancel_rx.clone(),
                        current_query.clone(),
                        done_tx.clone(),
                    );
                    in_flight_for_current_gen = true;
                }
            }
            Some(finished_gen) = done_rx.recv() => {
                if finished_gen == current_query.generation {
                    if db_dirty {
                        db_dirty = false;
                        spawn_query_task(
                            data_source.clone(),
                            state.clone(),
                            host_cancel_rx.clone(),
                            current_query.clone(),
                            done_tx.clone(),
                        );
                        in_flight_for_current_gen = true;
                    } else {
                        in_flight_for_current_gen = false;
                    }
                }
            }
        }
    }
}

fn spawn_query_task(
    data_source: Arc<dyn HistoryDataSource>,
    state: Arc<SubscriptionState>,
    host_cancel_rx: watch::Receiver<bool>,
    query: HistoryQuery,
    done_tx: mpsc::UnboundedSender<u64>,
) {
    let generation = query.generation;
    tokio::spawn(async move {
        let query_result =
            tokio::task::spawn_blocking(move || data_source.query_page(&query)).await;
        if !state.is_cancelled() && !*host_cancel_rx.borrow() {
            match query_result {
                Ok(Ok(page)) => {
                    let _ = state.try_publish(generation, page);
                }
                Ok(Err(error)) => {
                    warn!(generation, %error, "History subscription query failed");
                }
                Err(join_error) => {
                    warn!(generation, %join_error, "History subscription query task panicked");
                }
            }
        }
        let _ = done_tx.send(generation);
    });
}

async fn run_delivery(
    state: Arc<SubscriptionState>,
    listener: Arc<dyn HistoryListener>,
    mut host_cancel_rx: watch::Receiver<bool>,
) {
    let mut cancel_rx = state.cancel_tx.subscribe();
    let mut snapshot_rx = state.snapshot_tx.subscribe();

    loop {
        if state.is_cancelled() || *host_cancel_rx.borrow() {
            break;
        }

        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    break;
                }
            }
            changed = host_cancel_rx.changed() => {
                if changed.is_err() || *host_cancel_rx.borrow() {
                    break;
                }
            }
            changed = snapshot_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                if state.is_cancelled() || *host_cancel_rx.borrow() {
                    break;
                }
                let Some(snapshot) = snapshot_rx.borrow_and_update().clone() else {
                    continue;
                };
                let listener_for_call = listener.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    listener_for_call.on_snapshot(snapshot);
                })
                .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;
    use tokio::runtime::Runtime;
    use tokio::sync::watch;

    use super::*;

    fn test_dao() -> (Arc<Database>, Arc<SqlPasteDao>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let dao = Arc::new(SqlPasteDao::new(
            AppInfo {
                app_instance_id: "local-app".into(),
                app_version: "0.1.0".into(),
                app_revision: "test".into(),
                user_name: "tester".into(),
                pairing_version: Some(3),
            },
            db.clone(),
            paths,
        ));
        (db, dao, dir)
    }

    fn insert_text(dao: &SqlPasteDao, text: &str, create_time: i64) -> i64 {
        let paste = PasteData {
            app_instance_id: "local-app".into(),
            paste_type: PasteType::TEXT.code,
            create_time,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                text.to_owned(),
                None,
            ))),
            ..Default::default()
        };
        dao.create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    }

    struct RecordingListener {
        snapshots: Mutex<Vec<HistorySnapshot>>,
        notify: Condvar,
        delay: Duration,
        _sentinel: Option<Arc<()>>,
    }

    impl RecordingListener {
        fn new(delay: Duration, sentinel: Option<Arc<()>>) -> Self {
            Self {
                snapshots: Mutex::new(Vec::new()),
                notify: Condvar::new(),
                delay,
                _sentinel: sentinel,
            }
        }

        fn wait_until(
            &self,
            timeout: Duration,
            mut predicate: impl FnMut(&[HistorySnapshot]) -> bool,
        ) -> Vec<HistorySnapshot> {
            let deadline = Instant::now() + timeout;
            let mut guard = self.snapshots.lock().unwrap();
            while !predicate(&guard) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for snapshots; received so far: {:?}",
                    *guard
                );
                let (next_guard, _) = self.notify.wait_timeout(guard, remaining).unwrap();
                guard = next_guard;
            }
            guard.clone()
        }

        fn count(&self) -> usize {
            self.snapshots.lock().unwrap().len()
        }
    }

    impl HistoryListener for RecordingListener {
        fn on_snapshot(&self, snapshot: HistorySnapshot) {
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            let mut guard = self.snapshots.lock().unwrap();
            guard.push(snapshot);
            self.notify.notify_all();
        }
    }

    /// Gate 1: A slow older query finishing after a newer fast query must be discarded and must
    /// never overwrite the newer snapshot.
    #[test]
    fn slow_query_out_of_order_result_is_discarded() {
        struct GatedSlowGen1Source {
            inner: DaoHistoryDataSource,
            gen1_started: (Mutex<bool>, Condvar),
            release_gen1: (Mutex<bool>, Condvar),
            gen1_finished: (Mutex<bool>, Condvar),
        }

        impl HistoryDataSource for GatedSlowGen1Source {
            fn query_page(&self, query: &HistoryQuery) -> Result<HistoryPageResult, UiError> {
                if query.generation == 1 {
                    {
                        let mut started = self.gen1_started.0.lock().unwrap();
                        *started = true;
                        self.gen1_started.1.notify_all();
                    }
                    let mut release = self.release_gen1.0.lock().unwrap();
                    while !*release {
                        release = self.release_gen1.1.wait(release).unwrap();
                    }
                    let result = self.inner.query_page(query);
                    {
                        let mut finished = self.gen1_finished.0.lock().unwrap();
                        *finished = true;
                        self.gen1_finished.1.notify_all();
                    }
                    return result;
                }
                self.inner.query_page(query)
            }

            fn subscribe_changes(&self) -> watch::Receiver<u64> {
                self.inner.subscribe_changes()
            }
        }

        let (_db, dao, _dir) = test_dao();
        insert_text(&dao, "alpha item", 100);
        insert_text(&dao, "beta item", 200);

        let source = Arc::new(GatedSlowGen1Source {
            inner: DaoHistoryDataSource::new(dao),
            gen1_started: (Mutex::new(false), Condvar::new()),
            release_gen1: (Mutex::new(false), Condvar::new()),
            gen1_finished: (Mutex::new(false), Condvar::new()),
        });

        let runtime = Runtime::new().unwrap();
        let service = HistoryService::with_data_source(source.clone(), runtime.handle().clone());
        let listener = Arc::new(RecordingListener::new(Duration::ZERO, None));

        // Start with slow query generation 1 ("alpha").
        let handle = service
            .subscribe(
                HistoryQuery {
                    generation: 1,
                    search_text: "alpha".into(),
                    ..Default::default()
                },
                listener.clone(),
            )
            .unwrap();

        // Wait until generation 1 is actively blocked inside the data source.
        {
            let mut started = source.gen1_started.0.lock().unwrap();
            while !*started {
                started = source.gen1_started.1.wait(started).unwrap();
            }
        }

        // Submit newer fast query generation 2 ("beta") while gen 1 is still stuck.
        handle.set_query(HistoryQuery {
            generation: 2,
            search_text: "beta".into(),
            ..Default::default()
        });

        // Also submit a stale generation 1 query directly — must be ignored immediately.
        handle.set_query(HistoryQuery {
            generation: 1,
            search_text: "alpha".into(),
            ..Default::default()
        });

        // Generation 2 completes and delivers without being blocked by slow generation 1.
        let snaps = listener.wait_until(Duration::from_secs(3), |s| {
            s.iter().any(|snap| snap.query_generation == 2)
        });
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].query_generation, 2);
        assert_eq!(snaps[0].items.len(), 1);
        assert_eq!(snaps[0].items[0].preview, "beta item");

        // Now release slow generation 1 and wait for its query_page call to finish.
        {
            let mut release = source.release_gen1.0.lock().unwrap();
            *release = true;
            source.release_gen1.1.notify_all();
        }
        {
            let mut finished = source.gen1_finished.0.lock().unwrap();
            while !*finished {
                finished = source.gen1_finished.1.wait(finished).unwrap();
            }
        }

        // Give the runtime a moment to process any erroneous publication.
        std::thread::sleep(Duration::from_millis(80));
        let all_snaps = listener.snapshots.lock().unwrap().clone();
        assert_eq!(
            all_snaps.len(),
            1,
            "slow generation 1 result must be discarded; got {all_snaps:?}"
        );
        assert_eq!(all_snaps[0].query_generation, 2);

        handle.cancel();
        service.shutdown();
    }

    /// Gate 2: A rapid burst of clipboard captures must coalesce via `watch` so the UI listener
    /// receives far fewer snapshots than captures, while always converging to the latest state.
    #[test]
    fn high_frequency_captures_coalesce_to_latest_snapshot() {
        let (_db, dao, _dir) = test_dao();
        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(dao.clone(), runtime.handle().clone());

        // Simulate a UI listener taking 25ms per snapshot update.
        let listener = Arc::new(RecordingListener::new(Duration::from_millis(25), None));
        let handle = service
            .subscribe(
                HistoryQuery {
                    generation: 1,
                    limit: 10,
                    ..Default::default()
                },
                listener.clone(),
            )
            .unwrap();

        // Wait for initial empty snapshot.
        listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());

        // Burst-insert 60 captures rapidly.
        const BURST_COUNT: usize = 60;
        let mut last_id = 0;
        for i in 1..=BURST_COUNT {
            last_id = insert_text(&dao, &format!("capture-{i}"), 1_000 + i as i64);
        }

        // Wait until the listener converges to a snapshot whose top card is the final capture.
        let snaps = listener.wait_until(Duration::from_secs(5), |s| {
            s.last()
                .and_then(|snap| snap.items.first())
                .is_some_and(|card| card.id == last_id)
        });

        let final_snap = snaps.last().unwrap();
        assert_eq!(final_snap.items.len(), 10);
        assert_eq!(
            final_snap.items[0].preview,
            format!("capture-{BURST_COUNT}")
        );
        assert_eq!(
            final_snap.items[9].preview,
            format!("capture-{}", BURST_COUNT - 9)
        );
        assert!(final_snap.has_more);
        assert_eq!(
            final_snap.next_cursor,
            Some(HistoryCursor {
                created_at_ms: final_snap.items[9].created_at_ms,
                id: final_snap.items[9].id,
            })
        );

        // Coalescing check: 60 burst captures must NOT produce 60+ deliveries.
        assert!(
            snaps.len() < BURST_COUNT / 2,
            "expected watch coalescing to collapse {BURST_COUNT} burst captures, but received {} snapshots",
            snaps.len()
        );

        // Revisions must be strictly increasing.
        for pair in snaps.windows(2) {
            assert!(pair[1].revision > pair[0].revision);
        }

        handle.cancel();
        service.shutdown();
    }

    /// Gate 3: Cancelling or dropping `SubscriptionHandle` must stop snapshot delivery and
    /// release the `Arc<dyn HistoryListener>`.
    #[test]
    fn unsubscribe_and_drop_release_listener_and_stop_delivery() {
        let (_db, dao, _dir) = test_dao();
        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(dao.clone(), runtime.handle().clone());

        let sentinel = Arc::new(());
        let weak_sentinel = Arc::downgrade(&sentinel);

        let listener = Arc::new(RecordingListener::new(Duration::ZERO, Some(sentinel)));
        let weak_listener = Arc::downgrade(&listener);

        let handle = service
            .subscribe(
                HistoryQuery {
                    generation: 1,
                    limit: 20,
                    ..Default::default()
                },
                listener.clone(),
            )
            .unwrap();

        listener.wait_until(Duration::from_secs(3), |s| !s.is_empty());
        let count_before_drop = listener.count();

        // Drop our strong reference to `listener` so only the subscription tasks hold it.
        drop(listener);
        assert!(
            weak_listener.upgrade().is_some(),
            "subscription tasks should hold the listener while active"
        );

        // Dropping the handle cancels the subscription and releases the listener.
        drop(handle);

        let deadline = Instant::now() + Duration::from_secs(3);
        while weak_listener.upgrade().is_some() || weak_sentinel.upgrade().is_some() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for unsubscribed listener to be dropped"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // Subsequent captures must not recreate or invoke the listener.
        insert_text(&dao, "after unsubscribe", 5_000);
        std::thread::sleep(Duration::from_millis(50));
        assert!(weak_listener.upgrade().is_none());
        assert_eq!(count_before_drop, 1);

        service.shutdown();
    }

    /// Verifies `(created_at_ms, id)` cursor pagination walks all pages stably, including
    /// multiple items sharing the exact same timestamp.
    #[test]
    fn cursor_pagination_walks_all_pages_stably() {
        let (_db, dao, _dir) = test_dao();
        let id1 = insert_text(&dao, "same-ts-1", 1_000);
        let id2 = insert_text(&dao, "same-ts-2", 1_000);
        let id3 = insert_text(&dao, "same-ts-3", 1_000);
        let id4 = insert_text(&dao, "newer-4", 2_000);
        let id5 = insert_text(&dao, "oldest-5", 500);

        let runtime = Runtime::new().unwrap();
        let service = HistoryService::new(dao, runtime.handle().clone());

        let mut collected_ids = Vec::new();
        let mut cursor = None;
        let mut pages = 0;

        loop {
            let snap = service
                .query_page(HistoryQuery {
                    generation: pages + 1,
                    limit: 2,
                    after: cursor,
                    ..Default::default()
                })
                .unwrap();
            pages += 1;
            collected_ids.extend(snap.items.iter().map(|card| card.id));
            if !snap.has_more {
                assert!(snap.next_cursor.is_none());
                break;
            }
            cursor = snap.next_cursor;
            assert!(cursor.is_some());
        }

        assert_eq!(pages, 3);
        assert_eq!(collected_ids, vec![id4, id3, id2, id1, id5]);
        service.shutdown();
    }
}
