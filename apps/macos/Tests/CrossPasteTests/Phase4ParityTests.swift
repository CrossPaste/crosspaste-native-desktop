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

    // MARK: - P4-2: ColorPickerSheetView checkerboard dual-tile contrast

    func testColorCardTextContrastCompositesTranslucentColorsOverCheckerboard() {
        let lightSurface: UInt32 = 0xFFFF_FFFF
        let darkSurface: UInt32 = 0xFF1F_1F1F

        // Transparent black (#00000000) over the light checkerboard resolves to black text
        // with no extra backdrop because both light and dark tiles are bright enough (>= 4.5:1).
        let transparentBlack = Int32(bitPattern: 0x0000_0000)
        let lightTransparentStyle = CardColorAccessibility.resolveCheckerboardTextStyle(
            colorArgb: transparentBlack,
            surfaceArgb: lightSurface
        )
        XCTAssertEqual(lightTransparentStyle.textArgb, CardColorAccessibility.blackArgb)
        XCTAssertNil(lightTransparentStyle.badgeBackgroundArgb)

        // Very faint black (#1A000000) over the light checkerboard also resolves to bare black text.
        let faintBlack = Int32(bitPattern: 0x1A00_0000)
        let lightFaintStyle = CardColorAccessibility.resolveCheckerboardTextStyle(
            colorArgb: faintBlack,
            surfaceArgb: lightSurface
        )
        XCTAssertEqual(lightFaintStyle.textArgb, CardColorAccessibility.blackArgb)
        XCTAssertNil(lightFaintStyle.badgeBackgroundArgb)

        // Transparent black (#00000000) over the dark checkerboard spans high-contrast light and
        // dark tiles where neither bare black nor bare white reaches 4.5:1 across both tiles, so
        // it must supply an opaque dark pill backdrop with white text.
        let darkTransparentStyle = CardColorAccessibility.resolveCheckerboardTextStyle(
            colorArgb: transparentBlack,
            surfaceArgb: darkSurface
        )
        XCTAssertEqual(darkTransparentStyle.badgeBackgroundArgb, darkSurface)
        XCTAssertEqual(darkTransparentStyle.textArgb, CardColorAccessibility.whiteArgb)
        XCTAssertGreaterThanOrEqual(
            CardColorAccessibility.contrastRatio(darkTransparentStyle.textArgb, darkSurface),
            4.5
        )

        // Opaque dark color resolves to bare white text regardless of surface theme.
        let opaqueBlack = Int32(bitPattern: 0xFF00_0000)
        for surface in [lightSurface, darkSurface] {
            let style = CardColorAccessibility.resolveCheckerboardTextStyle(
                colorArgb: opaqueBlack,
                surfaceArgb: surface
            )
            XCTAssertEqual(style.textArgb, CardColorAccessibility.whiteArgb)
            XCTAssertNil(style.badgeBackgroundArgb)
        }

        // Opaque light color resolves to bare black text regardless of surface theme.
        let opaqueWhite = Int32(bitPattern: 0xFFFF_FFFF)
        for surface in [lightSurface, darkSurface] {
            let style = CardColorAccessibility.resolveCheckerboardTextStyle(
                colorArgb: opaqueWhite,
                surfaceArgb: surface
            )
            XCTAssertEqual(style.textArgb, CardColorAccessibility.blackArgb)
            XCTAssertNil(style.badgeBackgroundArgb)
        }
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

    func testGrantAccessibilityStartupPromptGatingAndPriorityOverInstallCli() async {
        XCTAssertTrue(
            SettingsStore.shouldShowGrantAccessibilityPrompt(
                isAttached: true,
                showGrantAccessibility: true,
                accessibilityTrusted: false,
                hasBlockingModal: false
            )
        )
        XCTAssertFalse(
            SettingsStore.shouldShowGrantAccessibilityPrompt(
                isAttached: false,
                showGrantAccessibility: true,
                accessibilityTrusted: false,
                hasBlockingModal: false
            )
        )
        XCTAssertFalse(
            SettingsStore.shouldShowGrantAccessibilityPrompt(
                isAttached: true,
                showGrantAccessibility: false,
                accessibilityTrusted: false,
                hasBlockingModal: false
            )
        )
        XCTAssertFalse(
            SettingsStore.shouldShowGrantAccessibilityPrompt(
                isAttached: true,
                showGrantAccessibility: true,
                accessibilityTrusted: nil,
                hasBlockingModal: false
            )
        )
        XCTAssertFalse(
            SettingsStore.shouldShowGrantAccessibilityPrompt(
                isAttached: true,
                showGrantAccessibility: true,
                accessibilityTrusted: true,
                hasBlockingModal: false
            )
        )
        XCTAssertFalse(
            SettingsStore.shouldShowGrantAccessibilityPrompt(
                isAttached: true,
                showGrantAccessibility: true,
                accessibilityTrusted: false,
                hasBlockingModal: true
            )
        )

        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(store.snapshot.showGrantAccessibility)
        XCTAssertNil(store.accessibilityStartupProbeState)

        let accessibilityExp = XCTestExpectation(description: "Accessibility probe completes")
        let cliExp = XCTestExpectation(description: "CLI probe completes")
        let probeCount = LockedCounter()
        store.probeAccessibilityPermissionIfNeeded {
            probeCount.increment()
            accessibilityExp.fulfill()
            return false
        }
        // Second call is a no-op once the one-time startup probe has started.
        store.probeAccessibilityPermissionIfNeeded {
            probeCount.increment()
            return true
        }
        store.probeCliToolStatusIfNeeded {
            cliExp.fulfill()
            return CliToolStatus(
                state: .notInstalled,
                commandName: "crosspaste",
                binaryPath: "/Applications/CrossPaste.app/Contents/MacOS/crosspaste-cli",
                linkPath: "/usr/local/bin/crosspaste",
                shells: []
            )
        }

        await fulfillment(of: [accessibilityExp, cliExp], timeout: 2.0)
        try? await Task.sleep(nanoseconds: 50_000_000)

        XCTAssertEqual(probeCount.value, 1)
        XCTAssertEqual(store.accessibilityStartupProbeState, false)
        // Accessibility prompt shows first and blocks InstallCliDialog.
        let showingGrant = store.isShowingGrantAccessibilityPrompt(hasBlockingModal: false)
        XCTAssertTrue(showingGrant)
        XCTAssertFalse(store.isShowingInstallCliPrompt(hasBlockingModal: showingGrant))

        // Dismissing GrantAccessibilityDialog persists showGrantAccessibility = false and lets InstallCliDialog appear next.
        store.dismissGrantAccessibilityPrompt()
        XCTAssertFalse(store.snapshot.showGrantAccessibility)
        let showingGrantAfterDismiss = store.isShowingGrantAccessibilityPrompt(hasBlockingModal: false)
        XCTAssertFalse(showingGrantAfterDismiss)
        XCTAssertTrue(store.isShowingInstallCliPrompt(hasBlockingModal: showingGrantAfterDismiss))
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
