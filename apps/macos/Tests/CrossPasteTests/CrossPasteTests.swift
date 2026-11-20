import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

private final class FakeSubscriptionHandle: SubscriptionHandleProtocol, @unchecked Sendable {
    private let lock = NSLock()
    private var _queries: [HistoryQuery] = []
    private var _cancelled = false

    var queries: [HistoryQuery] {
        lock.lock()
        defer { lock.unlock() }
        return _queries
    }

    func setQuery(query: HistoryQuery) {
        lock.lock()
        _queries.append(query)
        lock.unlock()
    }

    func cancel() {
        lock.lock()
        _cancelled = true
        lock.unlock()
    }

    func isCancelled() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return _cancelled
    }
}

private final class FakeAppHost: AppHostProtocol, @unchecked Sendable {
    private let lock = NSLock()
    var syncStatusValue: SyncStatus = .running(port: 12345)
    var pasteOutcome: Result<PasteWriteOutcome, CrossPasteError> = .success(
        PasteWriteOutcome(pasteId: 1, writtenToClipboard: true, readyToPaste: true)
    )
    var pageHandler: (@Sendable (HistoryQuery) throws -> HistorySnapshot)?
    var shutdownCount = 0
    var lastSubscriptionHandle: FakeSubscriptionHandle?
    var lastListener: HistoryListener?
    var lastPasteMode: PasteWriteMode?

    func appInstanceId() -> String { "test-instance" }

    func copyPaste(pasteId: Int64, mode: PasteWriteMode, updateCreateTime: Bool) throws -> PasteWriteOutcome {
        try pasteSelected(pasteId: pasteId, mode: mode)
    }

    func isRunning() -> Bool { true }

    func pasteSelected(pasteId: Int64, mode: PasteWriteMode) throws -> PasteWriteOutcome {
        lock.lock()
        lastPasteMode = mode
        let result = pasteOutcome
        lock.unlock()
        return try result.get()
    }

    func queryHistoryPage(query: HistoryQuery) throws -> HistorySnapshot {
        if let handler = pageHandler {
            return try handler(query)
        }
        return HistorySnapshot(
            revision: 1,
            queryGeneration: query.generation,
            items: [],
            nextCursor: nil,
            hasMore: false
        )
    }

    func shutdown() {
        lock.lock()
        shutdownCount += 1
        lock.unlock()
    }

    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        fatalError("Use FakeAppHostProtocol wrapper or direct applySnapshot in unit tests")
    }

    func syncStatus() -> SyncStatus { syncStatusValue }
}

private struct FakePermissionChecker: AccessibilityPermissionChecking {
    let trusted: Bool
    func isAccessibilityTrusted() -> Bool { trusted }
}

private final class RecordingKeystrokeDispatcher: PasteKeystrokeDispatching, @unchecked Sendable {
    private let lock = NSLock()
    private var _count = 0

    var sendCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _count
    }

    func sendCommandV() {
        lock.lock()
        _count += 1
        lock.unlock()
    }
}

private func makeCard(id: Int64, preview: String = "item") -> PasteCardViewModel {
    PasteCardViewModel(
        id: id,
        createdAtMs: 1_700_000_000_000 + id,
        kind: .text,
        preview: preview,
        title: nil,
        sourceApp: "Notes",
        sourceIconPath: nil,
        thumbnailPath: nil,
        colorArgb: nil,
        fileCount: nil,
        sizeBytes: 12,
        favorite: false,
        isRemote: false,
        isLoading: false
    )
}

final class CrossPasteTests: XCTestCase {
    func testLaunchOptionsParsesMinimizeFlag() {
        XCTAssertFalse(LaunchOptions.parse(arguments: ["CrossPaste"]).startMinimized)
        XCTAssertTrue(LaunchOptions.parse(arguments: ["CrossPaste", "--minimize"]).startMinimized)
        XCTAssertTrue(LaunchOptions.parse(arguments: ["CrossPaste", "--other", "--minimize"]).startMinimized)
    }

    func testColorFormattingExtractsArgbComponentsAndHex() {
        let orangeOpaque = Int32(bitPattern: 0xFFFF_8000)
        let components = ColorFormatting.components(fromArgb: orangeOpaque)
        XCTAssertEqual(components.alpha, 1.0, accuracy: 0.001)
        XCTAssertEqual(components.red, 1.0, accuracy: 0.001)
        XCTAssertEqual(components.green, 128.0 / 255.0, accuracy: 0.001)
        XCTAssertEqual(components.blue, 0.0, accuracy: 0.001)
        XCTAssertEqual(ColorFormatting.hexString(fromArgb: orangeOpaque), "#FF8000")

        let translucent = Int32(bitPattern: 0x8012_3456)
        XCTAssertEqual(ColorFormatting.hexString(fromArgb: translucent), "#80123456")
    }

    func testIMECommandRouterProtectsActiveComposition() {
        let commands: [Selector] = [
            #selector(NSResponder.moveUp(_:)),
            #selector(NSResponder.moveDown(_:)),
            #selector(NSResponder.insertNewline(_:)),
            #selector(NSResponder.cancelOperation(_:)),
        ]
        for selector in commands {
            XCTAssertNil(
                IMECommandRouter.route(selector: selector, hasMarkedText: true, shiftPressed: false),
                "Active IME composition must not be intercepted for \(selector)"
            )
        }

        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.moveUp(_:)), hasMarkedText: false, shiftPressed: false),
            .moveUp
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.moveDown(_:)), hasMarkedText: false, shiftPressed: false),
            .moveDown
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.insertNewline(_:)), hasMarkedText: false, shiftPressed: false),
            .submit(primaryOnly: false)
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.insertNewline(_:)), hasMarkedText: false, shiftPressed: true),
            .submit(primaryOnly: true)
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.cancelOperation(_:)), hasMarkedText: false, shiftPressed: false),
            .cancel
        )
    }

    @MainActor
    func testHistoryStoreDropsStaleGenerationsAndPreservesSelectionById() {
        let store = HistoryStore(pageSize: 20)
        store.updateSearchText("abc")
        let gen = store.currentGeneration

        let snap1 = HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 10, preview: "first"), makeCard(id: 20, preview: "second")],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        )
        store.applySnapshot(snap1)
        XCTAssertEqual(store.items.map(\.id), [10, 20])
        XCTAssertEqual(store.selectedPasteId, 10)

        store.select(pasteId: 20)
        XCTAssertEqual(store.selectedPasteId, 20)

        // A stale snapshot from an older generation must be ignored.
        let stale = HistorySnapshot(
            revision: 99,
            queryGeneration: gen - 1,
            items: [makeCard(id: 999, preview: "stale")],
            nextCursor: nil,
            hasMore: false
        )
        store.applySnapshot(stale)
        XCTAssertEqual(store.items.map(\.id), [10, 20])
        XCTAssertEqual(store.selectedPasteId, 20)

        // A newer revision inserting a new item at top must keep id=20 selected.
        let snap2 = HistorySnapshot(
            revision: 2,
            queryGeneration: gen,
            items: [makeCard(id: 30, preview: "newest"), makeCard(id: 10, preview: "first"), makeCard(id: 20, preview: "second")],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        )
        store.applySnapshot(snap2)
        XCTAssertEqual(store.items.map(\.id), [30, 10, 20])
        XCTAssertEqual(store.selectedPasteId, 20)
    }

    @MainActor
    func testHistoryStorePaginationDeduplicatesAndMergesWithLiveRefresh() {
        let store = HistoryStore(pageSize: 2)
        store.submitCurrentQuery()
        let gen = store.currentGeneration

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: gen,
            items: [makeCard(id: 30), makeCard(id: 20)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_020, id: 20),
            hasMore: true
        ))

        // Append second page containing an overlapping id (20) and a new id (10).
        store.applyNextPage(
            HistorySnapshot(
                revision: 2,
                queryGeneration: gen,
                items: [makeCard(id: 20), makeCard(id: 10)],
                nextCursor: nil,
                hasMore: false
            ),
            expectedGeneration: gen
        )
        XCTAssertEqual(store.items.map(\.id), [30, 20, 10])
        XCTAssertFalse(store.hasMore)

        // Live refresh adds id=40 at top while retaining previously loaded extra page id=10.
        store.applySnapshot(HistorySnapshot(
            revision: 3,
            queryGeneration: gen,
            items: [makeCard(id: 40), makeCard(id: 30)],
            nextCursor: HistoryCursor(createdAtMs: 1_700_000_000_030, id: 30),
            hasMore: true
        ))
        XCTAssertEqual(store.items.map(\.id), [40, 30, 10])
    }

    @MainActor
    func testPasteActionControllerAutoPastesWhenTrusted() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5)
        )

        var order: [String] = []
        let exp = expectation(description: "auto paste completes")

        controller.performPaste(
            pasteId: 42,
            mode: .default,
            host: host,
            onBeforeFocusRestore: { order.append("hide") },
            restoreFocus: { order.append("focus") },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically(pasteId: 42))
                order.append("done")
                exp.fulfill()
            }
        )

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(order, ["hide", "focus", "done"])
        XCTAssertEqual(dispatcher.sendCount, 1)
    }

    @MainActor
    func testPasteActionControllerDegradesGracefullyWithoutAccessibilityPermission() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: false),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5)
        )

        let exp = expectation(description: "fallback completes")

        controller.performPaste(
            pasteId: 77,
            mode: .primaryOnly,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: {},
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 77))
                exp.fulfill()
            }
        )

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(dispatcher.sendCount, 0)
        XCTAssertEqual(host.lastPasteMode, .primaryOnly)
    }

    func testLifecycleControllerHandlesAlreadyRunningAndIdempotentShutdown() {
        let alreadyRunning = AppLifecycleController {
            throw CrossPasteError.AlreadyRunning(runningPid: "4321")
        }
        let exp1 = expectation(description: "already running reported")
        alreadyRunning.start { state in
            if case let .alreadyRunning(pid) = state {
                XCTAssertEqual(pid, "4321")
            } else {
                XCTFail("Expected alreadyRunning state, got \(state)")
            }
            exp1.fulfill()
        }
        wait(for: [exp1], timeout: 2.0)

        let host = FakeAppHost()
        let running = AppLifecycleController { host }
        let exp2 = expectation(description: "running reported")
        running.start { state in
            if case .running = state {
                exp2.fulfill()
            } else {
                XCTFail("Expected running state")
            }
        }
        wait(for: [exp2], timeout: 2.0)

        running.shutdownSynchronously()
        running.shutdownSynchronously()
        XCTAssertEqual(host.shutdownCount, 1)
    }

    @MainActor
    func testCrossPastePanelUsesNonActivatingStyleAndCanBecomeKey() {
        let panel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 480, height: 540))
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        XCTAssertTrue(panel.canBecomeKey)
        XCTAssertFalse(panel.canBecomeMain)
        XCTAssertTrue(panel.isFloatingPanel)
        XCTAssertFalse(panel.hidesOnDeactivate)
    }

    @MainActor
    func testHistoryStoreHandlesHighFrequencyRevisionBurstInOrder() {
        let store = HistoryStore(pageSize: 50)
        store.submitCurrentQuery()
        let gen = store.currentGeneration

        // Simulate 100 rapid captures arriving in order plus an out-of-order older revision.
        for rev in UInt64(1)...UInt64(100) {
            store.applySnapshot(HistorySnapshot(
                revision: rev,
                queryGeneration: gen,
                items: [makeCard(id: Int64(rev), preview: "burst-\(rev)")],
                nextCursor: nil,
                hasMore: false
            ))
        }
        // Out-of-order older revision must be discarded.
        store.applySnapshot(HistorySnapshot(
            revision: 42,
            queryGeneration: gen,
            items: [makeCard(id: 42, preview: "out-of-order")],
            nextCursor: nil,
            hasMore: false
        ))

        XCTAssertEqual(store.lastAppliedRevision, 100)
        XCTAssertEqual(store.items.map(\.id), [100])
        XCTAssertEqual(store.items.first?.preview, "burst-100")
    }
}
