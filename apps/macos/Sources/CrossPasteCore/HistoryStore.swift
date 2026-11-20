import CrossPasteFFI
import Foundation

/// Latest-value coalescing bridge between Rust's background `HistoryListener` callbacks and the
/// Swift `@MainActor`. Drops any queued updates immediately once `invalidate()` is called.
final class HistoryListenerBridge: HistoryListener, @unchecked Sendable {
    private let lock = NSLock()
    private var pendingSnapshot: HistorySnapshot?
    private var drainScheduled = false
    private var isActive = true
    private let onDeliver: @MainActor (HistorySnapshot) -> Void

    init(onDeliver: @escaping @MainActor (HistorySnapshot) -> Void) {
        self.onDeliver = onDeliver
    }

    func invalidate() {
        lock.lock()
        isActive = false
        pendingSnapshot = nil
        lock.unlock()
    }

    func onSnapshot(snapshot: HistorySnapshot) {
        let shouldSchedule: Bool = {
            lock.lock()
            defer { lock.unlock() }
            guard isActive else { return false }
            pendingSnapshot = snapshot
            if drainScheduled {
                return false
            }
            drainScheduled = true
            return true
        }()

        guard shouldSchedule else { return }

        Task { @MainActor [weak self] in
            self?.drainOnMainActor()
        }
    }

    @MainActor
    private func drainOnMainActor() {
        while true {
            let next: HistorySnapshot? = {
                lock.lock()
                defer { lock.unlock() }
                guard isActive else {
                    pendingSnapshot = nil
                    drainScheduled = false
                    return nil
                }
                if let snapshot = pendingSnapshot {
                    pendingSnapshot = nil
                    return snapshot
                }
                drainScheduled = false
                return nil
            }()

            guard let snapshot = next else { return }
            onDeliver(snapshot)
        }
    }
}

/// Main-actor view model for the floating clipboard history panel.
@MainActor
public final class HistoryStore: ObservableObject {
    public nonisolated static let defaultPageSize: UInt32 = 50

    @Published public var searchText: String = ""
    @Published public private(set) var items: [PasteCardViewModel] = []
    @Published public private(set) var selectedPasteId: Int64?
    @Published public private(set) var hasMore: Bool = false
    @Published public private(set) var isLoadingMore: Bool = false
    @Published public private(set) var isSubscribed: Bool = false
    @Published public private(set) var syncStatus: SyncStatus?
    @Published public var bannerMessage: String?
    @Published public private(set) var displayedGeneration: UInt64 = 0

    public private(set) var currentGeneration: UInt64 = 0
    public private(set) var lastAppliedRevision: UInt64 = 0

    /// True only once the displayed snapshot matches the latest submitted query generation.
    /// Paste actions are gated on this so stale rows from a previous query cannot be pasted.
    public var isSnapshotCurrent: Bool {
        currentGeneration > 0 && displayedGeneration == currentGeneration
    }

    private let pageSize: UInt32
    private let workQueue = DispatchQueue(label: "com.crosspaste.macos.history-query", qos: .userInitiated)
    private var host: AppHostProtocol?
    private var subscriptionHandle: SubscriptionHandleProtocol?
    private var listenerBridge: HistoryListenerBridge?
    private var extraPagesItems: [PasteCardViewModel] = []
    private var nextCursor: HistoryCursor?
    private var isRefreshingTail: Bool = false
    private var pendingLoadMore: Bool = false

    public init(pageSize: UInt32 = HistoryStore.defaultPageSize) {
        self.pageSize = pageSize
    }

    public var selectedIndex: Int? {
        guard let selectedPasteId else { return nil }
        return items.firstIndex(where: { $0.id == selectedPasteId })
    }

    public var selectedCard: PasteCardViewModel? {
        guard isSnapshotCurrent else { return nil }
        guard let selectedPasteId else { return items.first }
        return items.first(where: { $0.id == selectedPasteId }) ?? items.first
    }

    public func updateSyncStatus(_ status: SyncStatus) {
        syncStatus = status
    }

    public func activateSubscription(host: AppHostProtocol) {
        deactivateSubscription()

        self.host = host
        isSubscribed = true
        bannerMessage = nil
        extraPagesItems = []
        nextCursor = nil
        isLoadingMore = false
        isRefreshingTail = false
        pendingLoadMore = false

        currentGeneration &+= 1
        let generation = currentGeneration
        lastAppliedRevision = 0
        let initialQuery = makeQuery(generation: generation, after: nil)

        let bridge = HistoryListenerBridge { [weak self] snapshot in
            self?.applySnapshot(snapshot)
        }
        listenerBridge = bridge

        workQueue.async { [weak self] in
            do {
                let handle = try host.subscribeHistory(initialQuery: initialQuery, listener: bridge)
                Task { @MainActor [weak self] in
                    guard let self else {
                        handle.cancel()
                        return
                    }
                    // If the panel was closed before subscribeHistory returned, cancel immediately.
                    guard self.isSubscribed, self.listenerBridge === bridge else {
                        handle.cancel()
                        return
                    }
                    self.subscriptionHandle = handle
                    // If the user already typed a newer query while subscribe was starting, push it.
                    if self.currentGeneration != generation {
                        handle.setQuery(query: self.makeQuery(generation: self.currentGeneration, after: nil))
                    }
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed else { return }
                    self.bannerMessage = AppLifecycleController.describe(error)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed else { return }
                    self.bannerMessage = error.localizedDescription
                }
            }
        }
    }

    public func deactivateSubscription() {
        isSubscribed = false
        isLoadingMore = false
        isRefreshingTail = false
        pendingLoadMore = false
        listenerBridge?.invalidate()
        listenerBridge = nil
        subscriptionHandle?.cancel()
        subscriptionHandle = nil
    }

    public func updateSearchText(_ newText: String) {
        guard newText != searchText else { return }
        searchText = newText
        submitCurrentQuery()
    }

    public func clearSearch() {
        updateSearchText("")
    }

    public func submitCurrentQuery() {
        currentGeneration &+= 1
        lastAppliedRevision = 0
        extraPagesItems = []
        nextCursor = nil
        isLoadingMore = false
        isRefreshingTail = false
        pendingLoadMore = false

        guard isSubscribed, let handle = subscriptionHandle else { return }
        let query = makeQuery(generation: currentGeneration, after: nil)
        workQueue.async {
            handle.setQuery(query: query)
        }
    }

    /// Applies a live snapshot from the Rust subscription, discarding stale generations and older
    /// revisions, preserving selection by stable `id`, and keeping any loaded extra pages
    /// contiguous with the refreshed first page.
    public func applySnapshot(_ snapshot: HistorySnapshot) {
        guard snapshot.queryGeneration == currentGeneration else {
            return
        }
        if snapshot.revision < lastAppliedRevision {
            return
        }
        lastAppliedRevision = snapshot.revision
        displayedGeneration = snapshot.queryGeneration

        if isLoadingMore {
            // An in-flight load-more was issued against an older revision/cursor. Mark it pending
            // so it will retry against the reconciled cursor once this refresh settles.
            pendingLoadMore = true
            isLoadingMore = false
        }

        if extraPagesItems.isEmpty || !snapshot.hasMore || snapshot.items.isEmpty {
            isRefreshingTail = false
            extraPagesItems = []
            items = snapshot.items
            nextCursor = snapshot.nextCursor
            hasMore = snapshot.hasMore
            reconcileSelection()
            if pendingLoadMore {
                pendingLoadMore = false
                if hasMore {
                    loadMoreIfNeeded()
                }
            }
            return
        } else if let boundary = snapshot.items.last {
            // Preserve all previously loaded rows strictly older than the refreshed first page's
            // tail in `(createdAtMs, id)` keyset order so items pushed off page 1 (e.g. when a new
            // capture arrives) never leave a gap or break selection.
            var seenIds = Set(snapshot.items.map(\.id))
            let contiguousTail = items.filter { candidate in
                Self.isStrictlyOlder(candidate, than: boundary)
                    && seenIds.insert(candidate.id).inserted
            }
            extraPagesItems = contiguousTail
            items = snapshot.items + contiguousTail
            if contiguousTail.isEmpty {
                isRefreshingTail = false
                nextCursor = snapshot.nextCursor
                hasMore = snapshot.hasMore
                reconcileSelection()
                if pendingLoadMore {
                    pendingLoadMore = false
                    if hasMore {
                        loadMoreIfNeeded()
                    }
                }
                return
            } else if let firstPageCursor = snapshot.nextCursor, let host {
                isRefreshingTail = true
                refreshExtraPagesFromDatabase(
                    host: host,
                    firstPageItems: snapshot.items,
                    after: firstPageCursor,
                    targetExtraCount: contiguousTail.count,
                    generation: currentGeneration,
                    revision: snapshot.revision
                )
            } else {
                isRefreshingTail = false
            }
        }

        reconcileSelection()
    }

    /// Requests the next page using `nextCursor` when scrolling to the bottom of the list.
    public func loadMoreIfNeeded() {
        guard isSubscribed, isSnapshotCurrent, !isLoadingMore, let host else {
            return
        }
        if isRefreshingTail {
            // Defer until the in-flight tail refresh reconciles `nextCursor` and `hasMore`.
            pendingLoadMore = true
            return
        }
        guard hasMore, let cursor = nextCursor else {
            return
        }

        isLoadingMore = true
        let generation = currentGeneration
        let revision = lastAppliedRevision
        let query = makeQuery(generation: generation, after: cursor)

        workQueue.async { [weak self] in
            do {
                let page = try host.queryHistoryPage(query: query)
                Task { @MainActor [weak self] in
                    self?.applyNextPage(
                        page,
                        expectedGeneration: generation,
                        expectedRevision: revision,
                        expectedCursor: cursor
                    )
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if self.currentGeneration == generation && self.lastAppliedRevision == revision {
                        self.isLoadingMore = false
                        self.bannerMessage = AppLifecycleController.describe(error)
                    }
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if self.currentGeneration == generation && self.lastAppliedRevision == revision {
                        self.isLoadingMore = false
                        self.bannerMessage = error.localizedDescription
                    }
                }
            }
        }
    }

    public func applyNextPage(
        _ page: HistorySnapshot,
        expectedGeneration: UInt64,
        expectedRevision: UInt64? = nil,
        expectedCursor: HistoryCursor? = nil
    ) {
        let revisionMatches = expectedRevision.map { $0 == lastAppliedRevision } ?? true
        let cursorMatches = expectedCursor.map { $0 == nextCursor } ?? true

        guard expectedGeneration == currentGeneration,
              page.queryGeneration == currentGeneration,
              revisionMatches,
              cursorMatches,
              !isRefreshingTail
        else {
            // Discard stale page from an older generation, revision, or superseded cursor.
            if expectedGeneration == currentGeneration && isRefreshingTail {
                pendingLoadMore = true
            }
            return
        }

        isLoadingMore = false
        var seenIds = Set(items.map(\.id))
        let newItems = page.items.filter { seenIds.insert($0.id).inserted }
        if !newItems.isEmpty {
            extraPagesItems.append(contentsOf: newItems)
            items.append(contentsOf: newItems)
        }
        nextCursor = page.nextCursor
        hasMore = page.hasMore && page.nextCursor != nil
        reconcileSelection()
    }

    public func select(pasteId: Int64) {
        guard items.contains(where: { $0.id == pasteId }) else { return }
        selectedPasteId = pasteId
    }

    public func moveSelection(delta: Int) {
        guard !items.isEmpty else {
            selectedPasteId = nil
            return
        }
        let current = selectedIndex ?? 0
        let next = min(max(current + delta, 0), items.count - 1)
        selectedPasteId = items[next].id
    }

    private func refreshExtraPagesFromDatabase(
        host: AppHostProtocol,
        firstPageItems: [PasteCardViewModel],
        after initialCursor: HistoryCursor,
        targetExtraCount: Int,
        generation: UInt64,
        revision: UInt64
    ) {
        let searchSnapshot = searchText
        let pageLimit = pageSize
        workQueue.async { [weak self] in
            var collected: [PasteCardViewModel] = []
            var cursor: HistoryCursor? = initialCursor
            var more = true
            var succeeded = true

            while collected.count < targetExtraCount, let currentCursor = cursor {
                let remaining = targetExtraCount - collected.count
                let limit = min(pageLimit, UInt32(remaining))
                let query = HistoryQuery(
                    generation: generation,
                    searchText: searchSnapshot,
                    kindFilter: [],
                    localOnly: nil,
                    limit: max(1, limit),
                    after: currentCursor
                )
                guard let page = try? host.queryHistoryPage(query: query) else {
                    succeeded = false
                    break
                }
                collected.append(contentsOf: page.items)
                cursor = page.nextCursor
                more = page.hasMore && page.nextCursor != nil
                if page.items.isEmpty || !more {
                    break
                }
            }

            Task { @MainActor [weak self] in
                guard let self,
                      self.currentGeneration == generation,
                      self.lastAppliedRevision == revision
                else {
                    return
                }
                self.isRefreshingTail = false
                if succeeded {
                    var seenIds = Set(firstPageItems.map(\.id))
                    let dedupedTail = collected.filter { seenIds.insert($0.id).inserted }
                    self.extraPagesItems = dedupedTail
                    self.items = firstPageItems + dedupedTail
                    self.nextCursor = cursor
                    self.hasMore = more
                    self.reconcileSelection()
                }
                if self.pendingLoadMore {
                    self.pendingLoadMore = false
                    if self.hasMore {
                        self.loadMoreIfNeeded()
                    }
                }
            }
        }
    }

    private static func isStrictlyOlder(_ lhs: PasteCardViewModel, than rhs: PasteCardViewModel) -> Bool {
        if lhs.createdAtMs != rhs.createdAtMs {
            return lhs.createdAtMs < rhs.createdAtMs
        }
        return lhs.id < rhs.id
    }

    private func reconcileSelection() {
        guard !items.isEmpty else {
            selectedPasteId = nil
            return
        }
        if let current = selectedPasteId, items.contains(where: { $0.id == current }) {
            return
        }
        selectedPasteId = items[0].id
    }

    private func makeQuery(generation: UInt64, after: HistoryCursor?) -> HistoryQuery {
        HistoryQuery(
            generation: generation,
            searchText: searchText,
            kindFilter: [],
            localOnly: nil,
            limit: pageSize,
            after: after
        )
    }
}
