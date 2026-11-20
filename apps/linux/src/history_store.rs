//! Presentation store for the Linux history window.
//!
//! Owns transient view state (search text, kind filter, monotonic query generation, stable-ID
//! selection, and appended pagination pages) while delegating querying and live updates to
//! `crosspaste-ui-core` through [`LatestValueMailbox`].

use std::collections::HashSet;
use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, DEFAULT_HISTORY_LIMIT, HistoryCursor, HistoryListener, HistoryQuery, HistorySnapshot,
    PasteCardViewModel, PasteKind, SubscriptionHandle, UiError,
};

use crate::mailbox::LatestValueMailbox;

/// Abstract subscription handle so [`HistoryStore`] can be unit-tested without a real runtime.
pub trait HistorySubscription: Send + Sync {
    fn set_query(&self, query: HistoryQuery);
    fn cancel(&self);
}

impl HistorySubscription for SubscriptionHandle {
    fn set_query(&self, query: HistoryQuery) {
        SubscriptionHandle::set_query(self, query);
    }

    fn cancel(&self) {
        SubscriptionHandle::cancel(self);
    }
}

/// Abstract history host implemented by [`AppHost`].
pub trait HistoryHost: Send + Sync {
    fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<Box<dyn HistorySubscription>, UiError>;

    fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError>;
}

impl HistoryHost for AppHost {
    fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<Box<dyn HistorySubscription>, UiError> {
        AppHost::subscribe_history(self, initial_query, listener)
            .map(|handle| Box::new(handle) as Box<dyn HistorySubscription>)
    }

    fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        AppHost::query_history_page(self, query)
    }
}

/// [`HistoryListener`] adapter that pushes snapshots into a [`LatestValueMailbox`] and triggers a
/// single UI wakeup callback whenever the mailbox transitions from idle to scheduled.
pub struct MailboxHistoryListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<HistorySnapshot>>,
    schedule_wakeup: W,
}

impl<W> MailboxHistoryListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    pub fn new(mailbox: Arc<LatestValueMailbox<HistorySnapshot>>, schedule_wakeup: W) -> Self {
        Self {
            mailbox,
            schedule_wakeup,
        }
    }
}

impl<W> HistoryListener for MailboxHistoryListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_snapshot(&self, snapshot: HistorySnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// Presentation-layer state for the history list view.
pub struct HistoryStore {
    search_text: String,
    kind_filter: Option<PasteKind>,
    page_size: u32,
    generation: u64,
    last_applied_generation: u64,
    last_applied_revision: u64,
    items: Vec<PasteCardViewModel>,
    selected_id: Option<i64>,
    next_cursor: Option<HistoryCursor>,
    has_more: bool,
    is_loading: bool,
    is_loading_more: bool,
    error_message: Option<String>,
    subscription: Option<Box<dyn HistorySubscription>>,
    mailbox: Option<Arc<LatestValueMailbox<HistorySnapshot>>>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_LIMIT)
    }
}

impl HistoryStore {
    pub fn new(page_size: u32) -> Self {
        Self {
            search_text: String::new(),
            kind_filter: None,
            page_size: if page_size == 0 {
                DEFAULT_HISTORY_LIMIT
            } else {
                page_size
            },
            generation: 0,
            last_applied_generation: 0,
            last_applied_revision: 0,
            items: Vec::new(),
            selected_id: None,
            next_cursor: None,
            has_more: false,
            is_loading: false,
            is_loading_more: false,
            error_message: None,
            subscription: None,
            mailbox: None,
        }
    }

    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    pub fn kind_filter(&self) -> Option<PasteKind> {
        self.kind_filter
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn items(&self) -> &[PasteCardViewModel] {
        &self.items
    }

    pub fn selected_id(&self) -> Option<i64> {
        self.selected_id
    }

    pub fn selected_item(&self) -> Option<&PasteCardViewModel> {
        let selected_id = self.selected_id?;
        self.items.iter().find(|item| item.id == selected_id)
    }

    pub fn has_more(&self) -> bool {
        self.has_more
    }

    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    pub fn is_loading_more(&self) -> bool {
        self.is_loading_more
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn is_attached(&self) -> bool {
        self.subscription.is_some()
    }

    /// Attaches a live history subscription backed by a fresh [`LatestValueMailbox`].
    pub fn attach<W>(&mut self, host: &dyn HistoryHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach();
        self.generation = self.generation.saturating_add(1);
        self.is_loading = true;
        self.is_loading_more = false;
        self.error_message = None;

        let mailbox = LatestValueMailbox::new();
        let listener = Arc::new(MailboxHistoryListener::new(
            mailbox.clone(),
            schedule_wakeup,
        ));
        let query = self.build_query(None);

        match host.subscribe_history(query, listener) {
            Ok(subscription) => {
                self.mailbox = Some(mailbox);
                self.subscription = Some(subscription);
                Ok(())
            }
            Err(err) => {
                mailbox.close();
                self.is_loading = false;
                self.error_message = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// Cancels the active subscription and closes the mailbox so queued updates are discarded.
    pub fn detach(&mut self) {
        if let Some(mailbox) = self.mailbox.take() {
            mailbox.close();
        }
        if let Some(subscription) = self.subscription.take() {
            subscription.cancel();
        }
        self.is_loading = false;
        self.is_loading_more = false;
    }

    /// Drains the latest coalesced snapshot from the active mailbox and applies it if fresh.
    ///
    /// Returns `true` if view state changed and the GTK list should re-render.
    pub fn drain_mailbox(&mut self) -> bool {
        let Some(mailbox) = self.mailbox.as_ref() else {
            return false;
        };
        let Some(snapshot) = mailbox.take_latest() else {
            return false;
        };
        self.apply_snapshot(snapshot)
    }

    /// Updates the search text and submits a new generation-tagged query if attached.
    pub fn set_search_text(&mut self, text: String) {
        if self.search_text == text {
            return;
        }
        self.search_text = text;
        self.submit_updated_query();
    }

    /// Updates the optional kind filter and submits a new generation-tagged query if attached.
    pub fn set_kind_filter(&mut self, kind: Option<PasteKind>) {
        if self.kind_filter == kind {
            return;
        }
        self.kind_filter = kind;
        self.submit_updated_query();
    }

    fn submit_updated_query(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.is_loading_more = false;
        self.error_message = None;
        if let Some(subscription) = self.subscription.as_ref() {
            self.is_loading = true;
            subscription.set_query(self.build_query(None));
        }
    }

    /// Applies a revisioned snapshot if it matches the current generation and is not older than
    /// the last applied revision.
    ///
    /// Returns `true` when accepted, `false` when discarded as stale.
    pub fn apply_snapshot(&mut self, snapshot: HistorySnapshot) -> bool {
        if snapshot.query_generation != self.generation {
            return false;
        }
        if snapshot.query_generation == self.last_applied_generation
            && snapshot.revision <= self.last_applied_revision
        {
            return false;
        }

        self.last_applied_generation = snapshot.query_generation;
        self.last_applied_revision = snapshot.revision;
        self.items = snapshot.items;
        self.next_cursor = snapshot.next_cursor;
        self.has_more = snapshot.has_more;
        self.is_loading = false;
        self.is_loading_more = false;
        self.error_message = None;
        self.reconcile_selection();
        true
    }

    /// Builds a one-shot cursor pagination query for loading the next page, if available.
    pub fn prepare_load_more(&mut self) -> Option<HistoryQuery> {
        if self.is_loading_more || !self.has_more {
            return None;
        }
        let cursor = self.next_cursor?;
        self.is_loading_more = true;
        Some(self.build_query(Some(cursor)))
    }

    /// Appends a completed next-page snapshot if its generation still matches the active query.
    pub fn apply_loaded_page(
        &mut self,
        result: Result<HistorySnapshot, UiError>,
        generation: u64,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.is_loading_more = false;
        match result {
            Ok(page) => {
                let mut seen: HashSet<i64> = self.items.iter().map(|item| item.id).collect();
                for item in page.items {
                    if seen.insert(item.id) {
                        self.items.push(item);
                    }
                }
                self.next_cursor = page.next_cursor;
                self.has_more = page.has_more;
                self.reconcile_selection();
                true
            }
            Err(err) => {
                self.error_message = Some(err.to_string());
                true
            }
        }
    }

    /// Selects a specific paste by stable ID if present in the current window.
    pub fn select_id(&mut self, paste_id: i64) -> bool {
        if self.items.iter().any(|item| item.id == paste_id) && self.selected_id != Some(paste_id) {
            self.selected_id = Some(paste_id);
            true
        } else {
            false
        }
    }

    /// Moves selection up (`delta < 0`) or down (`delta > 0`) within the current list bounds.
    pub fn move_selection(&mut self, delta: isize) -> bool {
        if self.items.is_empty() {
            self.selected_id = None;
            return false;
        }
        let current_idx = self
            .selected_id
            .and_then(|id| self.items.iter().position(|item| item.id == id))
            .unwrap_or(0);
        let max_idx = self.items.len() - 1;
        let next_idx = if delta < 0 {
            current_idx.saturating_sub(delta.unsigned_abs())
        } else {
            current_idx.saturating_add(delta as usize).min(max_idx)
        };
        let next_id = self.items[next_idx].id;
        if self.selected_id != Some(next_id) {
            self.selected_id = Some(next_id);
            true
        } else {
            false
        }
    }

    fn build_query(&self, after: Option<HistoryCursor>) -> HistoryQuery {
        HistoryQuery {
            generation: self.generation,
            search_text: self.search_text.clone(),
            kind_filter: self.kind_filter.into_iter().collect(),
            local_only: None,
            limit: self.page_size,
            after,
        }
    }

    fn reconcile_selection(&mut self) {
        if let Some(selected_id) = self.selected_id
            && self.items.iter().any(|item| item.id == selected_id)
        {
            return;
        }
        self.selected_id = self.items.first().map(|item| item.id);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    fn sample_card(id: i64, preview: &str) -> PasteCardViewModel {
        PasteCardViewModel {
            id,
            created_at_ms: id * 1000,
            kind: PasteKind::Text,
            preview: preview.to_owned(),
            title: None,
            source_app: Some("Terminal".into()),
            source_icon_path: None,
            thumbnail_path: None,
            color_argb: None,
            file_count: None,
            size_bytes: preview.len() as i64,
            favorite: false,
            is_remote: false,
            is_loading: false,
        }
    }

    struct MockSub {
        queries: Arc<Mutex<Vec<HistoryQuery>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl HistorySubscription for MockSub {
        fn set_query(&self, query: HistoryQuery) {
            self.queries.lock().unwrap().push(query);
        }

        fn cancel(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }

    struct MockHost {
        queries: Arc<Mutex<Vec<HistoryQuery>>>,
        cancelled: Arc<AtomicBool>,
        listener: Mutex<Option<Arc<dyn HistoryListener>>>,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                queries: Arc::new(Mutex::new(Vec::new())),
                cancelled: Arc::new(AtomicBool::new(false)),
                listener: Mutex::new(None),
            }
        }

        fn emit(&self, snapshot: HistorySnapshot) {
            if let Some(listener) = self.listener.lock().unwrap().as_ref() {
                listener.on_snapshot(snapshot);
            }
        }
    }

    impl HistoryHost for MockHost {
        fn subscribe_history(
            &self,
            initial_query: HistoryQuery,
            listener: Arc<dyn HistoryListener>,
        ) -> Result<Box<dyn HistorySubscription>, UiError> {
            self.queries.lock().unwrap().push(initial_query);
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(MockSub {
                queries: self.queries.clone(),
                cancelled: self.cancelled.clone(),
            }))
        }

        fn query_history_page(&self, _query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
            Err(UiError::HostStopped)
        }
    }

    #[test]
    fn discards_stale_generation_and_preserves_selection_by_stable_id() {
        let host = MockHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let wakeups_cb = wakeups.clone();
        let mut store = HistoryStore::new(50);

        store
            .attach(&host, move || {
                wakeups_cb.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        assert_eq!(store.generation(), 1);

        // Emit burst of two snapshots for generation 1; mailbox coalesces to latest.
        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(10, "first")],
            next_cursor: None,
            has_more: false,
        });
        host.emit(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: vec![sample_card(20, "newest"), sample_card(10, "first")],
            next_cursor: None,
            has_more: false,
        });
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);
        assert!(store.drain_mailbox());
        assert_eq!(store.items().len(), 2);
        assert_eq!(store.selected_id(), Some(20));

        // Select id 10, then receive a new revision with a new top item: selection stays on 10.
        assert!(store.select_id(10));
        host.emit(HistorySnapshot {
            revision: 3,
            query_generation: 1,
            items: vec![
                sample_card(30, "brand new"),
                sample_card(20, "newest"),
                sample_card(10, "first"),
            ],
            next_cursor: None,
            has_more: false,
        });
        assert!(store.drain_mailbox());
        assert_eq!(store.selected_id(), Some(10));

        // Advance search query to generation 2; late generation 1 snapshot must be rejected.
        store.set_search_text("hello".into());
        assert_eq!(store.generation(), 2);
        assert!(!store.apply_snapshot(HistorySnapshot {
            revision: 4,
            query_generation: 1,
            items: vec![sample_card(99, "stale")],
            next_cursor: None,
            has_more: false,
        }));
        assert_eq!(store.items().len(), 3);
    }

    #[test]
    fn detach_cancels_subscription_and_discards_queued_snapshots() {
        let host = MockHost::new();
        let mut store = HistoryStore::new(50);
        store.attach(&host, || {}).unwrap();

        host.emit(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(1, "queued")],
            next_cursor: None,
            has_more: false,
        });

        store.detach();
        assert!(host.cancelled.load(Ordering::SeqCst));
        assert!(!store.drain_mailbox());
        assert!(store.items().is_empty());
    }

    #[test]
    fn move_selection_clamps_to_list_bounds_and_load_more_deduplicates() {
        let mut store = HistoryStore::new(2);
        let host = MockHost::new();
        store.attach(&host, || {}).unwrap();

        assert!(store.apply_snapshot(HistorySnapshot {
            revision: 1,
            query_generation: 1,
            items: vec![sample_card(3, "three"), sample_card(2, "two")],
            next_cursor: Some(HistoryCursor {
                created_at_ms: 2000,
                id: 2,
            }),
            has_more: true,
        }));
        assert_eq!(store.selected_id(), Some(3));
        assert!(store.move_selection(1));
        assert_eq!(store.selected_id(), Some(2));
        assert!(!store.move_selection(1));
        assert!(store.move_selection(-1));
        assert_eq!(store.selected_id(), Some(3));

        let next_query = store.prepare_load_more().expect("expected next page query");
        assert_eq!(next_query.after.unwrap().id, 2);

        let accepted = store.apply_loaded_page(
            Ok(HistorySnapshot {
                revision: 2,
                query_generation: 1,
                items: vec![sample_card(2, "dup"), sample_card(1, "one")],
                next_cursor: None,
                has_more: false,
            }),
            next_query.generation,
        );
        assert!(accepted);
        let ids: Vec<i64> = store.items().iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![3, 2, 1]);
        assert!(!store.has_more());
    }
}
