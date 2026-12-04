import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

@MainActor
final class Phase4ParityTests: XCTestCase {
    // MARK: - P4-1: iPhone Duo platform icon & layered fill opacity

    func testDevicePlatformKindIphoneDuoMapsToFoldedIconWithTwoOpacityLayers() {
        XCTAssertEqual(DevicePlatformKind.iphoneDuo.icon, .deviceIphoneDuo)
        XCTAssertEqual(DevicePlatformKind.iphone.icon, .deviceIphone)

        guard case let .monochromeFill(layers) = CrossPasteIcon.deviceIphoneDuo.renderMode else {
            return XCTFail("Expected deviceIphoneDuo to render as monochromeFill")
        }
        XCTAssertEqual(layers.count, 2)
        XCTAssertFalse(layers[0].evenOdd)
        XCTAssertEqual(layers[0].opacity, 0.55, accuracy: 0.001)
        XCTAssertTrue(layers[1].evenOdd)
        XCTAssertEqual(layers[1].opacity, 1.0, accuracy: 0.001)

        let rendered = CrossPasteIcon.deviceIphoneDuo.nsImage(size: 24, tintColor: .systemBlue)
        XCTAssertNotNil(rendered)
    }

    // MARK: - P4-2: ColorPickerSheetView checkerboard alpha-composited text contrast

    func testColorCardTextContrastCompositesTranslucentColorsOverCheckerboard() {
        let lightSurface: UInt32 = 0xFFFF_FFFF
        let lightBackdrop = CardColorAccessibility.checkerboardBackdropArgb(over: lightSurface)
        XCTAssertEqual((lightBackdrop >> 24) & 0xFF, 0xFF)

        // Transparent black (#00000000) over the light checkerboard resolves to black text
        // (previously ignored alpha and picked white text on a bright checkerboard).
        let transparentBlack = Int32(bitPattern: 0x0000_0000)
        XCTAssertEqual(
            CardColorAccessibility.resolveColorCardTextArgb(
                colorArgb: transparentBlack,
                backdropArgb: lightBackdrop
            ),
            CardColorAccessibility.blackArgb
        )

        // Very faint black (#1A000000) over the light checkerboard also resolves to black text.
        let faintBlack = Int32(bitPattern: 0x1A00_0000)
        XCTAssertEqual(
            CardColorAccessibility.resolveColorCardTextArgb(
                colorArgb: faintBlack,
                backdropArgb: lightBackdrop
            ),
            CardColorAccessibility.blackArgb
        )

        // Opaque dark color resolves to white text regardless of backdrop.
        let opaqueBlack = Int32(bitPattern: 0xFF00_0000)
        XCTAssertEqual(
            CardColorAccessibility.resolveColorCardTextArgb(
                colorArgb: opaqueBlack,
                backdropArgb: lightBackdrop
            ),
            CardColorAccessibility.whiteArgb
        )

        // Opaque light color resolves to black text regardless of backdrop.
        let opaqueWhite = Int32(bitPattern: 0xFFFF_FFFF)
        XCTAssertEqual(
            CardColorAccessibility.resolveColorCardTextArgb(
                colorArgb: opaqueWhite,
                backdropArgb: lightBackdrop
            ),
            CardColorAccessibility.blackArgb
        )
    }

    // MARK: - P4-3: InstallCliDialog startup gating & dismissal

    func testInstallCliPromptGatingMatchesKotlinStartupPrompts() {
        XCTAssertTrue(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: true,
                showInstallCliPrompt: true,
                cliState: .notInstalled,
                hasBlockingModal: false
            )
        )

        // Detached host never prompts.
        XCTAssertFalse(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: false,
                showInstallCliPrompt: true,
                cliState: .notInstalled,
                hasBlockingModal: false
            )
        )

        // Cleared config flag suppresses the prompt.
        XCTAssertFalse(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: true,
                showInstallCliPrompt: false,
                cliState: .notInstalled,
                hasBlockingModal: false
            )
        )

        // Only `.notInstalled` triggers the one-time offer.
        for state in [
            CliSymlinkState.probing,
            .installed,
            .needsRepair,
            .translocated,
            .conflict,
            .externallyManaged,
            .binaryMissing,
        ] {
            XCTAssertFalse(
                SettingsStore.shouldShowInstallCliPrompt(
                    isAttached: true,
                    showInstallCliPrompt: true,
                    cliState: state,
                    hasBlockingModal: false
                ),
                "State \(state) should not trigger InstallCliDialog"
            )
        }

        // Higher-priority modals (e.g. GrantAccessibilityDialog) win and prevent stacking.
        XCTAssertFalse(
            SettingsStore.shouldShowInstallCliPrompt(
                isAttached: true,
                showInstallCliPrompt: true,
                cliState: .notInstalled,
                hasBlockingModal: true
            )
        )
    }

    func testSettingsStoreProbesCliOnceAndDismissesPromptFlag() async {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(store.snapshot.showInstallCliPrompt)
        XCTAssertEqual(store.cliStartupProbeState, .probing)

        let expectation = XCTestExpectation(description: "CLI probe completes")
        let probeCount = LockedCounter()
        store.probeCliToolStatusIfNeeded {
            probeCount.increment()
            expectation.fulfill()
            return CliToolStatus(
                state: .notInstalled,
                commandName: "crosspaste",
                binaryPath: "/Applications/CrossPaste.app/Contents/MacOS/crosspaste-cli",
                linkPath: "/usr/local/bin/crosspaste",
                shells: []
            )
        }
        // Second call is a no-op once the one-time startup probe has started.
        store.probeCliToolStatusIfNeeded {
            probeCount.increment()
            return CliToolStatus(
                state: .installed,
                commandName: "crosspaste",
                binaryPath: "/Applications/CrossPaste.app/Contents/MacOS/crosspaste-cli",
                linkPath: "/usr/local/bin/crosspaste",
                shells: []
            )
        }

        await fulfillment(of: [expectation], timeout: 2.0)
        // Wait briefly for the MainActor assignment task.
        try? await Task.sleep(nanoseconds: 50_000_000)

        XCTAssertEqual(probeCount.value, 1)
        XCTAssertEqual(store.cliStartupProbeState, .notInstalled)
        XCTAssertTrue(store.isShowingInstallCliPrompt(hasBlockingModal: false))
        XCTAssertFalse(store.isShowingInstallCliPrompt(hasBlockingModal: true))

        store.dismissInstallCliPrompt()
        XCTAssertFalse(store.snapshot.showInstallCliPrompt)
        XCTAssertFalse(store.isShowingInstallCliPrompt(hasBlockingModal: false))
    }
}

private final class LockedCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0

    func increment() {
        lock.lock()
        count += 1
        lock.unlock()
    }

    var value: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }
}
