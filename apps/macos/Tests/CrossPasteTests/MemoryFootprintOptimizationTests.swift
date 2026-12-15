import AppKit
@testable import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class MemoryFootprintOptimizationTests: XCTestCase {
    func testTrayIconLoaderDownsamplesHighResMenuBarAsset() throws {
        let icon = try XCTUnwrap(TrayIconLoader.loadMenuBarIcon())
        XCTAssertTrue(icon.isTemplate)
        XCTAssertEqual(icon.size, TrayIconLoader.iconPointSize)
        if let cgImage = icon.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            XCTAssertLessThanOrEqual(
                max(cgImage.width, cgImage.height),
                TrayIconLoader.maxPixelSize,
                "Tray icon must be downsampled instead of decoding the full 1602x1602 PNG"
            )
        }
    }

    func testAppIconLoaderDownsamplesRuntimeIconAsset() throws {
        let icon = try XCTUnwrap(AppIconLoader.loadAppIcon())
        XCTAssertTrue(icon.isValid)
        XCTAssertFalse(icon.isTemplate)
        if let cgImage = icon.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            XCTAssertLessThanOrEqual(
                max(cgImage.width, cgImage.height),
                AppIconLoader.maxPixelSize,
                "Runtime app icon must be capped to 256px to avoid 32MB AppKit snapshots"
            )
        }
    }

    func testImageCacheTrimTransientCachesEvictsThumbnailsAndCapsSourceIcons() throws {
        let width = 64
        let height = 64
        var rgba = [UInt8](repeating: 255, count: width * height * 4)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let cgImage: CGImage = try rgba.withUnsafeMutableBytes { buf in
            let ctx = try XCTUnwrap(CGContext(
                data: buf.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: colorSpace,
                bitmapInfo: bitmapInfo
            ))
            return try XCTUnwrap(ctx.makeImage())
        }
        let pngData = try XCTUnwrap(NSBitmapImageRep(cgImage: cgImage).representation(using: .png, properties: [:]))
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-trim-\(UUID().uuidString).png")
        try pngData.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }

        let cache = ImageCache(thumbnailCountLimit: 16, maxSourceIconEntries: 16)
        let expThumb = expectation(description: "thumb")
        cache.loadImage(path: url.path, maxPixelSize: 64, transform: .none) { _ in expThumb.fulfill() }
        wait(for: [expThumb], timeout: 3.0)

        let expIcon1 = expectation(description: "icon1")
        cache.loadImage(path: url.path, maxPixelSize: 48, transform: .sideCardCrop) { _ in expIcon1.fulfill() }
        wait(for: [expIcon1], timeout: 3.0)

        let expIcon2 = expectation(description: "icon2")
        cache.loadImage(path: url.path, maxPixelSize: 64, transform: .sideCardCrop) { _ in expIcon2.fulfill() }
        wait(for: [expIcon2], timeout: 3.0)

        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .none))
        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 48, transform: .sideCardCrop))
        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .sideCardCrop))

        cache.trimTransientCaches(maxRetainedSourceIcons: 1)

        XCTAssertNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .none))
        XCTAssertNil(cache.cachedImage(forPath: url.path, maxPixelSize: 48, transform: .sideCardCrop))
        XCTAssertNotNil(cache.cachedImage(forPath: url.path, maxPixelSize: 64, transform: .sideCardCrop))
    }

    @MainActor
    func testFloatingPanelControllerLazyCreationAndIdleTeardownReleasesPanelAndItems() async throws {
        _ = NSApplication.shared
        let store = HistoryStore(pageSize: 10)
        let lifecycle = AppLifecycleController()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            idleTeardownDelaySeconds: 0.05
        )

        XCTAssertFalse(
            controller.hasResidentPanel,
            "FloatingPanelController must not allocate an NSPanel or NSHostingView before first use"
        )
        controller.updateThemeMode(.light)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)
        XCTAssertFalse(controller.hasResidentPanel)

        controller.applyBottomDockedFrame(
            screenFrame: NSRect(x: 0, y: 0, width: 1440, height: 900),
            height: SearchWindowMetrics.defaultHeight
        )
        XCTAssertTrue(controller.hasResidentPanel)

        store.applySnapshot(
            HistorySnapshot(
                revision: 1,
                queryGeneration: store.currentGeneration,
                items: [
                    PasteCardViewModel(
                        id: 42,
                        createdAtMs: 1_700_000_000_000,
                        kind: .text,
                        preview: "idle teardown test",
                        title: nil,
                        sourceApp: "Notes",
                        sourceIconPath: nil,
                        thumbnailPath: nil,
                        colorArgb: nil,
                        fileCount: nil,
                        charCount: 18,
                        urlTitle: nil,
                        urlRaw: nil,
                        primaryFileName: nil,
                        primaryFilePath: nil,
                        externalFolderName: nil,
                        isRefFiles: false,
                        imageWidth: nil,
                        imageHeight: nil,
                        richBackgroundArgb: nil,
                        richPreviewHtml: nil,
                        richPreviewRtf: nil,
                        sizeBytes: 18,
                        favorite: false,
                        isRemote: false,
                        isLoading: false
                    ),
                ],
                nextCursor: nil,
                hasMore: false
            )
        )
        XCTAssertEqual(store.items.count, 1)

        controller.hidePanel(restoreFocus: false)
        try await Task.sleep(for: .milliseconds(120))

        XCTAssertFalse(controller.hasResidentPanel, "Hidden search panel must tear down after idle grace period")
        XCTAssertTrue(store.items.isEmpty, "Hidden HistoryStore items must be released after idle grace period")
    }

    @MainActor
    func testMainWindowControllerIdleTeardownReleasesWindowWhenHidden() async throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(localeStore: localeStore)
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            idleTeardownDelaySeconds: 0.05
        )

        XCTAssertFalse(controller.hasResidentWindow)
        controller.show(route: .settings)
        XCTAssertTrue(controller.hasResidentWindow)
        XCTAssertTrue(controller.isVisible)

        controller.hide()
        XCTAssertFalse(controller.isVisible)
        for _ in 0..<20 where controller.hasResidentWindow {
            try await Task.sleep(for: .milliseconds(30))
        }

        XCTAssertFalse(controller.hasResidentWindow, "Hidden Main Window must release its NSWindow and hosting tree after idle grace period")
    }

    @MainActor
    func testBubbleAndPastePanelControllersAllocateWindowsLazily() {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let bubble = BubbleWindowController(localeStore: localeStore)
        XCTAssertFalse(bubble.hasResidentWindow)
        XCTAssertFalse(bubble.isVisible)

        let pastePanel = PastePanelWindowController(
            lifecycle: AppLifecycleController(),
            localeStore: localeStore,
            notificationStore: NotificationStore(),
            fullscreenPollIntervalNanoseconds: 0,
            fullscreenProbe: { _, _ in false },
            listIdleTeardownDelaySeconds: 0.05
        )
        XCTAssertFalse(pastePanel.hasResidentButtonWindow)
        XCTAssertFalse(pastePanel.hasResidentListWindow)

        pastePanel.applySettings(
            showButton: true,
            buttonSize: .normal,
            themeMode: .system,
            fontURI: ""
        )
        XCTAssertTrue(pastePanel.hasResidentButtonWindow)
        XCTAssertFalse(pastePanel.hasResidentListWindow)

        pastePanel.applySettings(
            showButton: false,
            buttonSize: .normal,
            themeMode: .system,
            fontURI: ""
        )
        XCTAssertFalse(pastePanel.hasResidentButtonWindow)
        XCTAssertFalse(pastePanel.hasResidentListWindow)
    }

    func testMainWindowTargetUsableFrameRestoresPreviousSecondaryDisplayAndFallsBackWhenDisconnected() {
        let primaryFrame = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let primaryVisible = NSRect(x: 0, y: 0, width: 1440, height: 875)
        let secondaryFrame = NSRect(x: 1440, y: 0, width: 1440, height: 900)
        let secondaryVisible = NSRect(x: 1440, y: 0, width: 1440, height: 875)
        let previousOnSecondary = NSRect(x: 1600, y: 100, width: 600, height: 700)

        let resolvedUsable = MainWindowMetrics.targetUsableFrame(
            forPreviousFrame: previousOnSecondary,
            displays: [
                (frame: primaryFrame, visibleFrame: primaryVisible),
                (frame: secondaryFrame, visibleFrame: secondaryVisible),
            ],
            fallbackVisibleFrame: primaryVisible
        )
        XCTAssertEqual(resolvedUsable, secondaryVisible)

        let reclamped = MainWindowMetrics.reclampedFrame(
            preservingTopLeftOf: previousOnSecondary,
            in: resolvedUsable
        )
        XCTAssertEqual(reclamped.origin.x, 1600, accuracy: 0.5)

        // When the previous display is disconnected, fall back to the active main screen.
        let fallbackUsable = MainWindowMetrics.targetUsableFrame(
            forPreviousFrame: previousOnSecondary,
            displays: [(frame: primaryFrame, visibleFrame: primaryVisible)],
            fallbackVisibleFrame: primaryVisible
        )
        XCTAssertEqual(fallbackUsable, primaryVisible)
    }

    @MainActor
    func testMultiFilePasteCardRowViewDoesNotReloadDetailAcrossHeightPreviewAndThemeChanges() async throws {
        _ = NSApplication.shared
        let card = PasteCardViewModel(
            id: 909,
            createdAtMs: 1_700_000_000_000,
            kind: .file,
            preview: "3 files",
            title: "Archive",
            sourceApp: "Finder",
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: 3,
            charCount: nil,
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: "a.txt",
            primaryFilePath: "/tmp/a.txt",
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: 1024,
            favorite: false,
            isRemote: false,
            isLoading: false
        )

        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            private var _count = 0
            func increment() {
                lock.lock()
                _count += 1
                lock.unlock()
            }
            var value: Int {
                lock.lock()
                defer { lock.unlock() }
                return _count
            }
        }
        let detailRequestCounter = Counter()
        let localeStore = LocaleStore()

        func makeRootView(height: CGFloat, isDark: Bool) -> some View {
            let theme = CrossPasteTheme.resolve(isDark: isDark, fontFamily: nil)
            return PasteCardRowView(
                card: card,
                index: 0,
                metrics: SearchWindowMetrics(searchWindowHeight: height),
                isSelected: false,
                showTop9: false,
                relativeTime: "now",
                localeStore: localeStore,
                onDoubleTap: {},
                onCopy: {},
                onPaste: { _ in },
                onOpenDetail: {},
                onToggleTag: { _ in },
                onLoadDetailForDragAsync: { done in
                    detailRequestCounter.increment()
                    DispatchQueue.global().asyncAfter(deadline: .now() + 0.05) {
                        done(nil)
                    }
                },
                onDelete: {}
            )
            .environment(\.crossPasteTheme, theme)
            .environment(\.colorScheme, isDark ? .dark : .light)
        }

        let hosting = NSHostingView(rootView: AnyView(makeRootView(height: 300, isDark: false)))
        hosting.frame = NSRect(x: 0, y: 0, width: 320, height: 320)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 320),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = hosting
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        window.layoutIfNeeded()
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(detailRequestCounter.value, 1)

        // Simulate dragging the Appearance height slider + toggling theme while detail request is
        // in-flight and after it completes.
        for step in 1 ... 10 {
            let height = CGFloat(300 + step * 10)
            hosting.rootView = AnyView(makeRootView(height: height, isDark: step.isMultiple(of: 2)))
            hosting.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(10))
        }

        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(
            detailRequestCounter.value,
            1,
            "Resizing search window height preview or toggling theme must not re-fetch multi-file drag detail"
        )
    }
}
