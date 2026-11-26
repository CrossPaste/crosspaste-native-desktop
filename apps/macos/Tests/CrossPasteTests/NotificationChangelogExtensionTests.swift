import AppKit
import CFNetwork
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

final class NotificationChangelogExtensionTests: XCTestCase {

    // MARK: - MainWindowRouter Parity

    @MainActor
    func testNotificationCenterPreservesPreviousSidebarRootAndSupportsBackNavigation() {
        let router = MainWindowRouter(initialRoute: .settings)
        router.navigate(to: .appearanceSettings)
        XCTAssertEqual(router.sidebarRoot, .settings)

        router.navigate(to: .notificationCenter)
        XCTAssertEqual(router.currentRoute, .notificationCenter)
        XCTAssertEqual(router.sidebarRoot, .settings)
        XCTAssertTrue(router.canNavigateBack)

        router.navigateBack()
        XCTAssertEqual(router.currentRoute, .appearanceSettings)
        XCTAssertEqual(router.sidebarRoot, .settings)
    }

    @MainActor
    func testExtensionSubRoutesHighlightExtensionSidebarRoot() {
        let router = MainWindowRouter(initialRoute: .extension)
        for subRoute in [MainWindowRoute.ocrSettings, .cliTool, .mcpSettings, .plugins] {
            router.navigateAndClearStack(to: .extension)
            router.navigate(to: subRoute)
            XCTAssertEqual(router.sidebarRoot, .extension)
            XCTAssertTrue(router.canNavigateBack)
        }
    }

    // MARK: - Changelog Inline Markdown Parser & Bundled Entries

    func testChangelogInlineParserHandlesBoldAndLinksWithTrailingPunctuation() {
        let input = "Built-in **Translate** plugin; see https://crosspaste.com/docs/cli."
        let segments = ChangelogInlineParser.parse(input)
        XCTAssertEqual(
            segments,
            [
                .text("Built-in "),
                .bold("Translate"),
                .text(" plugin; see "),
                .link(url: "https://crosspaste.com/docs/cli", display: "https://crosspaste.com/docs/cli"),
                .text("."),
            ]
        )
    }

    func testBundledChangelogsLoadForEnglishAndChinese() {
        let en = loadChangelogEntriesForLocale(locale: "en")
        let zh = loadChangelogEntriesForLocale(locale: "zh")
        XCTAssertFalse(en.isEmpty)
        XCTAssertFalse(zh.isEmpty)
        XCTAssertEqual(en.first?.version, "3.0.0")
        XCTAssertEqual(zh.first?.version, "3.0.0")
    }

    // MARK: - Update Evaluation & Proxy Session Configuration

    func testUpdateMetadataAndVersionJsonEvaluationViaFFI() {
        let props = "app.version=3.2.0\napp.revision=10\n"
        let eval = evaluateUpdateMetadataProperties(currentVersion: "3.0.0", body: props)
        XCTAssertEqual(eval?.hasUpdate, true)
        XCTAssertEqual(eval?.latestVersion, "3.2.0")
        XCTAssertEqual(eval?.latestTag, "3.2.0.10")

        let json = #"{"version":"2.3.1","revision":"1"}"#
        let older = evaluateUpdateVersionJson(currentVersion: "3.0.0", body: json)
        XCTAssertEqual(older?.hasUpdate, false)
    }

    func testUpdateSessionAppliesHttpAndSocksProxyConfiguration() {
        var httpSettings = SettingsStore.defaultSnapshot()
        httpSettings.useManualProxy = true
        httpSettings.proxyType = "HTTP"
        httpSettings.proxyHost = "127.0.0.1"
        httpSettings.proxyPort = "7890"
        let httpSession = UpdateCheckStore.makeSession(from: httpSettings)
        defer { httpSession.invalidateAndCancel() }
        let httpProxy = httpSession.configuration.connectionProxyDictionary
        XCTAssertEqual(httpProxy?[kCFNetworkProxiesHTTPProxy as String] as? String, "127.0.0.1")
        XCTAssertEqual(httpProxy?[kCFNetworkProxiesHTTPPort as String] as? Int, 7890)
        XCTAssertEqual(httpProxy?[kCFNetworkProxiesHTTPSProxy as String] as? String, "127.0.0.1")

        var socksSettings = SettingsStore.defaultSnapshot()
        socksSettings.useManualProxy = true
        socksSettings.proxyType = "SOCKS"
        socksSettings.proxyHost = "127.0.0.1"
        socksSettings.proxyPort = "1080"
        let socksSession = UpdateCheckStore.makeSession(from: socksSettings)
        defer { socksSession.invalidateAndCancel() }
        let socksProxy = socksSession.configuration.connectionProxyDictionary
        XCTAssertEqual(socksProxy?[kCFNetworkProxiesSOCKSProxy as String] as? String, "127.0.0.1")
        XCTAssertEqual(socksProxy?[kCFNetworkProxiesSOCKSPort as String] as? Int, 1080)
    }

    // MARK: - OCR Language Catalog & Vision Mapping

    func testOCRLanguageCatalogSplitsJoinsAndMapsToAppleVisionCodes() {
        let parsed = OCRLanguageCatalog.splitConfig("chi_sim + eng + chi_sim + ")
        XCTAssertEqual(parsed, ["chi_sim", "eng"])
        XCTAssertEqual(OCRLanguageCatalog.joinConfig(parsed), "chi_sim+eng")

        let vision = OCRLanguageCatalog.visionRecognitionLanguages(for: "chi_sim+eng+jpn")
        XCTAssertEqual(vision, ["zh-Hans", "en-US", "ja-JP"])

        // Apple Vision does not support Persian (fa-IR): migrated `fas` configs must be flagged
        // as unavailable and filtered out so Vision falls back to automatic detection when empty.
        let persianOnly = OCRLanguageCatalog.visionRecognitionLanguages(for: "fas")
        XCTAssertTrue(persianOnly.isEmpty)
        let mixedWithPersian = OCRLanguageCatalog.visionRecognitionLanguages(for: "fas+eng+chi_sim")
        XCTAssertEqual(mixedWithPersian, ["en-US", "zh-Hans"])
        let unsupported = OCRLanguageCatalog.unsupportedLoadedOptions(for: "fas+eng")
        XCTAssertEqual(unsupported.map(\.id), ["fas"])
    }

    // MARK: - NotificationStore Saved Notifications State

    @MainActor
    func testNotificationStoreTracksSavedNotificationsAndClearOffline() {
        let store = NotificationStore()
        XCTAssertFalse(store.hasSavedNotifications)

        store.setSavedNotificationsForTesting([
            SavedNotificationViewModel(
                id: "n-1",
                titleKey: "ocr_no_language_loaded",
                title: "No language pack loaded",
                message: nil,
                messageType: .warning,
                createdAtMs: 1_000,
                relativeTime: "Just now"
            ),
        ])
        XCTAssertTrue(store.hasSavedNotifications)
        XCTAssertEqual(store.savedNotifications.count, 1)

        store.clearSavedNotifications()
        XCTAssertFalse(store.hasSavedNotifications)
        XCTAssertTrue(store.savedNotifications.isEmpty)
    }

    // MARK: - CLI Tool FFI Probe

    func testInspectCliToolReturnsValidStatusWithoutShellProbe() {
        let status = inspectCliTool(probeShells: false)
        XCTAssertEqual(status.commandName, "crosspaste")
        XCTAssertEqual(status.linkPath, "/usr/local/bin/crosspaste")
        XCTAssertTrue(status.shells.isEmpty)
    }

    // MARK: - Reusable Animated Segmented Control

    func testAnimatedSegmentedControlMetricsMatchKotlinTokens() {
        XCTAssertEqual(AnimatedSegmentedControlMetrics.trackCornerRadius, 12)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.trackPadding, 4)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.indicatorCornerRadius, 8)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.itemHorizontalPadding, 16)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.itemVerticalPadding, 8)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.labelFontSize, 12)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.springDampingFraction, 0.8)
        XCTAssertTrue(AnimatedSegmentedControlMetrics.usesGeometricSlide(reduceMotion: false))
        XCTAssertFalse(AnimatedSegmentedControlMetrics.usesGeometricSlide(reduceMotion: true))
    }

    @MainActor
    func testAnimatedSegmentedControlRendersCompactlyInLightAndDarkThemes() {
        for mode in [ThemeMode.light, ThemeMode.dark] {
            let theme = CrossPasteTheme.resolve(themeMode: mode, systemColorScheme: .light)
            let view = CrossPasteAnimatedSegmentedControl(
                items: ["HTTP", "SOCKS"],
                selectedItem: "SOCKS",
                label: { $0 },
                onSelect: { _ in }
            )
            .environment(\.crossPasteTheme, theme)

            let hosting = NSHostingView(rootView: view)
            let fitting = hosting.fittingSize
            XCTAssertGreaterThan(fitting.width, 80)
            XCTAssertLessThan(fitting.width, 260)
            XCTAssertGreaterThan(fitting.height, 24)
        }
    }

    func testAnimatedSegmentedControlIndicatorAnimationRespectsReduceMotion() {
        let standard = AnimatedSegmentedControlMetrics.indicatorAnimation(reduceMotion: false)
        let reduced = AnimatedSegmentedControlMetrics.indicatorAnimation(reduceMotion: true)
        XCTAssertNotEqual(standard, reduced)
        XCTAssertEqual(
            standard,
            .spring(
                response: AnimatedSegmentedControlMetrics.springResponse,
                dampingFraction: AnimatedSegmentedControlMetrics.springDampingFraction
            )
        )
        XCTAssertEqual(
            reduced,
            .easeInOut(duration: AnimatedSegmentedControlMetrics.reducedMotionDuration)
        )
    }
}
