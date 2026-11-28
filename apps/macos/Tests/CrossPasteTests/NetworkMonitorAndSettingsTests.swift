import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

private final class LockedCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0

    func increment() -> Int {
        lock.lock()
        defer { lock.unlock() }
        count += 1
        return count
    }

    var value: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }
}

final class NetworkMonitorAndSettingsTests: XCTestCase {
    func testWakeNotificationDispatchesAndStopsCleanly() {
        let center = NotificationCenter()
        let monitor = MacOSNetworkStateMonitor(
            notificationCenter: center,
            enablePathMonitor: false
        )

        let wakeExpectation = expectation(description: "system wake callback fires")
        let wakeCounter = LockedCounter()

        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                if wakeCounter.increment() == 1 {
                    wakeExpectation.fulfill()
                }
            }
        )

        center.post(name: NSWorkspace.didWakeNotification, object: nil)
        wait(for: [wakeExpectation], timeout: 2.0)

        monitor.stop()
        center.post(name: NSWorkspace.didWakeNotification, object: nil)

        // Allow any queued work to drain, then confirm no further wake callbacks fire after stop().
        let drain = expectation(description: "drain")
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.1) {
            drain.fulfill()
        }
        wait(for: [drain], timeout: 1.0)

        XCTAssertEqual(wakeCounter.value, 1)
    }

    func testRepeatedStartReplacesPreviousWakeObserverWithoutDuplicatingCallbacks() {
        let center = NotificationCenter()
        let monitor = MacOSNetworkStateMonitor(
            notificationCenter: center,
            enablePathMonitor: false
        )

        let firstCounter = LockedCounter()
        let secondCounter = LockedCounter()
        let secondFired = expectation(description: "second wake handler fires once")

        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                _ = firstCounter.increment()
            }
        )
        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                if secondCounter.increment() == 1 {
                    secondFired.fulfill()
                }
            }
        )

        center.post(name: NSWorkspace.didWakeNotification, object: nil)
        wait(for: [secondFired], timeout: 2.0)

        monitor.stop()
        XCTAssertEqual(firstCounter.value, 0)
        XCTAssertEqual(secondCounter.value, 1)
    }

    @MainActor
    func testSetDiscoveryEnabledAndToggleNetworkInterfacesMatchKotlinContract() {
        let store = SettingsStore(allowOfflineMutations: true)
        store.setNetworkInterfacesForTesting([
            NetworkInterfaceViewModel(
                name: "en0",
                hostAddress: "192.168.1.5",
                networkPrefixLength: 24,
                isLikelyVirtual: false
            ),
            NetworkInterfaceViewModel(
                name: "utun3",
                hostAddress: "10.8.0.2",
                networkPrefixLength: 24,
                isLikelyVirtual: true
            ),
        ])

        // Disabling discovery clears useNetworkInterfaces and sets enableDiscovery = false.
        XCTAssertTrue(store.setDiscoveryEnabled(false))
        XCTAssertFalse(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, [])

        // Re-enabling picks the first (preferred) sorted interface and sets enableDiscovery = true.
        XCTAssertTrue(store.setDiscoveryEnabled(true))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, ["en0"])

        // Checking a second interface appends it while keeping discovery enabled.
        XCTAssertTrue(store.toggleNetworkInterface("utun3", isChecked: true))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, ["en0", "utun3"])

        // Unchecking the first interface keeps discovery enabled while another remains.
        XCTAssertTrue(store.toggleNetworkInterface("en0", isChecked: false))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, ["utun3"])

        // Unchecking the last remaining interface automatically turns discovery off.
        XCTAssertTrue(store.toggleNetworkInterface("utun3", isChecked: false))
        XCTAssertFalse(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, [])

        // Enabling discovery while offline persists intent with an empty list.
        store.setNetworkInterfacesForTesting([])
        XCTAssertTrue(store.setDiscoveryEnabled(true))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, [])
    }

    func testCounterControlLogicMatchesKotlinCounterContract() {
        let range = SyncSettingsSpec.maxSyncFileSizeRange

        // Stepping by 1 honors lower bound 0 (Kotlin `rule = { it >= 0 }`).
        XCTAssertEqual(CounterControlLogic.steppedValue(current: 512, delta: -1, range: range), 511)
        XCTAssertEqual(CounterControlLogic.steppedValue(current: 512, delta: 1, range: range), 513)
        XCTAssertEqual(CounterControlLogic.steppedValue(current: 1, delta: -1, range: range), 0)
        XCTAssertNil(CounterControlLogic.steppedValue(current: 0, delta: -1, range: range))
        XCTAssertFalse(CounterControlLogic.canStep(current: 0, delta: -1, range: range))
        XCTAssertTrue(CounterControlLogic.canStep(current: 0, delta: 1, range: range))

        // Live digit-only parsing accepts 0 and positive integers within range, rejects invalid strings.
        XCTAssertEqual(CounterControlLogic.parseLiveInput("0", range: range), 0)
        XCTAssertEqual(CounterControlLogic.parseLiveInput("512", range: range), 512)
        XCTAssertEqual(CounterControlLogic.parseLiveInput("999999", range: range), 999_999)
        XCTAssertNil(CounterControlLogic.parseLiveInput("", range: range))
        XCTAssertNil(CounterControlLogic.parseLiveInput("-1", range: range))
        XCTAssertNil(CounterControlLogic.parseLiveInput("512MB", range: range))
        XCTAssertNil(CounterControlLogic.parseLiveInput("1000000", range: range))

        // Input sanitization keeps ASCII digits only.
        XCTAssertEqual(CounterControlLogic.filterDigits("51a2 MB!"), "512")
    }

    @MainActor
    func testSyncSettingsSpecMatchesKotlinIconsAndPortFormatting() {
        XCTAssertEqual(SyncSettingsSpec.formatPort(0, unknownLabel: "未知"), "未知")
        XCTAssertEqual(SyncSettingsSpec.formatPort(56349, unknownLabel: "未知"), "56349")

        // Verify 1:1 order and PasteTypeExt icons (Text = Title "T", RTF = Article, File = Docs).
        XCTAssertEqual(
            SyncSettingsSpec.contentTypeItems,
            [
                .init(kind: .text, localizationKey: "sync_text", icon: .title),
                .init(kind: .url, localizationKey: "sync_url", icon: .link),
                .init(kind: .html, localizationKey: "sync_html", icon: .code),
                .init(kind: .rtf, localizationKey: "sync_rtf", icon: .article),
                .init(kind: .image, localizationKey: "sync_image", icon: .image),
                .init(kind: .file, localizationKey: "sync_file", icon: .docs),
                .init(kind: .color, localizationKey: "sync_color", icon: .palette),
            ]
        )

        // Verify toggling each sync content type updates the matching SettingsSnapshot field.
        let store = SettingsStore(allowOfflineMutations: true)
        for item in SyncSettingsSpec.contentTypeItems {
            XCTAssertTrue(SyncSettingsSpec.isEnabled(item.kind, in: store.snapshot))
            XCTAssertTrue(store.update(SyncSettingsSpec.patch(for: item.kind, enabled: false)))
            XCTAssertFalse(SyncSettingsSpec.isEnabled(item.kind, in: store.snapshot))
        }
    }
}
