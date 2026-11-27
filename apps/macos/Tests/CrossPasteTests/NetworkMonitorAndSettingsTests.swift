import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

final class NetworkMonitorAndSettingsTests: XCTestCase {
    func testWakeNotificationDispatchesAndStopsCleanly() {
        let center = NotificationCenter()
        let monitor = MacOSNetworkStateMonitor(
            notificationCenter: center,
            enablePathMonitor: false
        )

        let wakeExpectation = expectation(description: "system wake callback fires")
        let lock = NSLock()
        var wakeCount = 0

        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                lock.lock()
                wakeCount += 1
                let count = wakeCount
                lock.unlock()
                if count == 1 {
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

        lock.lock()
        let finalCount = wakeCount
        lock.unlock()
        XCTAssertEqual(finalCount, 1)
    }

    func testRepeatedStartReplacesPreviousWakeObserverWithoutDuplicatingCallbacks() {
        let center = NotificationCenter()
        let monitor = MacOSNetworkStateMonitor(
            notificationCenter: center,
            enablePathMonitor: false
        )

        let lock = NSLock()
        var firstCount = 0
        var secondCount = 0
        let secondFired = expectation(description: "second wake handler fires once")

        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                lock.lock()
                firstCount += 1
                lock.unlock()
            }
        )
        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                lock.lock()
                secondCount += 1
                let c = secondCount
                lock.unlock()
                if c == 1 {
                    secondFired.fulfill()
                }
            }
        )

        center.post(name: NSWorkspace.didWakeNotification, object: nil)
        wait(for: [secondFired], timeout: 2.0)

        monitor.stop()
        lock.lock()
        XCTAssertEqual(firstCount, 0)
        XCTAssertEqual(secondCount, 1)
        lock.unlock()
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
}
