import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Thread-safe bridge from Rust's background `SettingsListener` callback onto the Swift `@MainActor`.
final class SettingsListenerBridge: SettingsListener, @unchecked Sendable {
    private let lock = NSLock()
    private var isActive = true
    private let onDeliver: @MainActor (SettingsSnapshot) -> Void

    init(onDeliver: @escaping @MainActor (SettingsSnapshot) -> Void) {
        self.onDeliver = onDeliver
    }

    func invalidate() {
        lock.lock()
        isActive = false
        lock.unlock()
    }

    func onSnapshot(snapshot: SettingsSnapshot) {
        let active: Bool = {
            lock.lock()
            defer { lock.unlock() }
            return isActive
        }()
        guard active else { return }
        Task { @MainActor [weak self] in
            guard let self else { return }
            let stillActive: Bool = {
                self.lock.lock()
                defer { self.lock.unlock() }
                return self.isActive
            }()
            guard stillActive else { return }
            self.onDeliver(snapshot)
        }
    }
}

/// Shared observable settings store backed by Rust's abstracted `ConfigManager` / `ConfigStore`.
///
/// Publishes typed `SettingsSnapshot` updates and applies live macOS appearance (`NSApp.appearance`)
/// whenever `themeMode` changes.
@MainActor
public final class SettingsStore: ObservableObject {
    @Published public private(set) var snapshot: SettingsSnapshot
    @Published public var lastErrorMessage: String?

    /// Invoked on the main actor whenever a new settings snapshot arrives.
    public var onSettingsChanged: ((SettingsSnapshot) -> Void)?

    private var host: AppHostProtocol?
    private var subscription: SettingsSubscriptionHandle?
    private var listenerBridge: SettingsListenerBridge?

    public init(initialSnapshot: SettingsSnapshot = SettingsStore.defaultSnapshot()) {
        self.snapshot = initialSnapshot
    }

    public nonisolated static func defaultSnapshot() -> SettingsSnapshot {
        SettingsSnapshot(
            revision: 0,
            appVersion: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0",
            languageCode: nil,
            font: "",
            themeMode: .system,
            enableAutoStartUp: true,
            enableDebugMode: false,
            searchWindowHeight: UInt32(SearchWindowMetrics.defaultHeight),
            showDockIcon: true,
            showPastePanelButton: false,
            pastePanelButtonSize: .normal,
            enablePasteboardListening: true,
            enableSkipPreLaunchPasteboardContent: true,
            pastePrimaryTypeOnly: true,
            enableUrlPreview: true,
            enableSoundEffect: true,
            maxNonFilePasteSizeMib: 8,
            maxBackupFileSizeMib: 32,
            largeFileDestinationPath: "",
            port: 13129,
            enableDiscovery: true,
            enableEncryptSync: false,
            enableClipboardRelay: false,
            enableAutoPastePull: true,
            enableAutoPullWriteClipboard: false,
            enableRemoteShowPairingCode: true,
            enableSyncText: true,
            enableSyncUrl: true,
            enableSyncHtml: true,
            enableSyncRtf: true,
            enableSyncImage: true,
            enableSyncFile: true,
            enableSyncColor: true,
            enabledSyncFileSizeLimit: true,
            maxSyncFileSizeMib: 512,
            useDefaultStoragePath: true,
            storagePath: "",
            effectiveStoragePath: "",
            enableExpirationCleanup: true,
            imageCleanTimeIndex: 6,
            fileCleanTimeIndex: 6,
            enableThresholdCleanup: true,
            maxStorageMib: 2048,
            cleanupPercentage: 20,
            showTutorial: true,
            lastSeenChangelogVersion: ""
        )
    }

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host
        if let initial = try? host.currentSettings() {
            applySnapshot(initial)
        }

        let bridge = SettingsListenerBridge { [weak self] next in
            self?.applySnapshot(next)
        }
        self.listenerBridge = bridge
        do {
            self.subscription = try host.subscribeSettings(listener: bridge)
        } catch {
            // Host may already be shutting down; keep the last known snapshot.
        }
    }

    public func detach() {
        listenerBridge?.invalidate()
        listenerBridge = nil
        subscription?.cancel()
        subscription = nil
        host = nil
    }

    /// Applies a partial settings update through Rust's `ConfigStore` abstraction.
    @discardableResult
    public func update(_ patch: SettingsPatch) -> Bool {
        guard let host else {
            applyOfflinePatch(patch)
            return true
        }
        do {
            let next = try host.updateSettings(patch: patch)
            lastErrorMessage = nil
            applySnapshot(next)
            return true
        } catch let error as CrossPasteError {
            lastErrorMessage = AppLifecycleController.describe(error)
            return false
        } catch {
            lastErrorMessage = error.localizedDescription
            return false
        }
    }

    public static func applyAppearance(for themeMode: ThemeMode) {
        guard let app = NSApp else { return }
        switch themeMode {
        case .light:
            app.appearance = NSAppearance(named: .aqua)
        case .dark:
            app.appearance = NSAppearance(named: .darkAqua)
        case .system:
            app.appearance = nil
        }
    }

    private func applySnapshot(_ next: SettingsSnapshot) {
        let changed = next != snapshot
        snapshot = next
        Self.applyAppearance(for: next.themeMode)
        if changed {
            onSettingsChanged?(next)
        }
    }

    /// Fallback mutation when running detached in SwiftUI previews or unit tests.
    private func applyOfflinePatch(_ patch: SettingsPatch) {
        var next = snapshot
        next.revision += 1
        if let v = patch.font { next.font = v }
        if let v = patch.themeMode { next.themeMode = v }
        if let v = patch.enableAutoStartUp { next.enableAutoStartUp = v }
        if let v = patch.enableDebugMode { next.enableDebugMode = v }
        if let v = patch.searchWindowHeight {
            let clamped = min(max(Int(v), Int(SearchWindowMetrics.minHeight)), Int(SearchWindowMetrics.maxHeight))
            next.searchWindowHeight = UInt32(clamped)
        }
        if let v = patch.showDockIcon { next.showDockIcon = v }
        if let v = patch.showPastePanelButton { next.showPastePanelButton = v }
        if let v = patch.pastePanelButtonSize { next.pastePanelButtonSize = v }
        if let v = patch.enablePasteboardListening { next.enablePasteboardListening = v }
        if let v = patch.enableSkipPreLaunchPasteboardContent { next.enableSkipPreLaunchPasteboardContent = v }
        if let v = patch.pastePrimaryTypeOnly { next.pastePrimaryTypeOnly = v }
        if let v = patch.enableUrlPreview { next.enableUrlPreview = v }
        if let v = patch.enableSoundEffect { next.enableSoundEffect = v }
        if let v = patch.maxNonFilePasteSizeMib { next.maxNonFilePasteSizeMib = v }
        if let v = patch.maxBackupFileSizeMib { next.maxBackupFileSizeMib = v }
        if let v = patch.largeFileDestinationPath { next.largeFileDestinationPath = v }
        if let v = patch.port { next.port = v }
        if let v = patch.enableDiscovery { next.enableDiscovery = v }
        if let v = patch.enableEncryptSync { next.enableEncryptSync = v }
        if let v = patch.enableClipboardRelay { next.enableClipboardRelay = v }
        if let v = patch.enableAutoPastePull { next.enableAutoPastePull = v }
        if let v = patch.enableAutoPullWriteClipboard { next.enableAutoPullWriteClipboard = v }
        if let v = patch.enableRemoteShowPairingCode { next.enableRemoteShowPairingCode = v }
        if let v = patch.enableSyncText { next.enableSyncText = v }
        if let v = patch.enableSyncUrl { next.enableSyncUrl = v }
        if let v = patch.enableSyncHtml { next.enableSyncHtml = v }
        if let v = patch.enableSyncRtf { next.enableSyncRtf = v }
        if let v = patch.enableSyncImage { next.enableSyncImage = v }
        if let v = patch.enableSyncFile { next.enableSyncFile = v }
        if let v = patch.enableSyncColor { next.enableSyncColor = v }
        if let v = patch.enabledSyncFileSizeLimit { next.enabledSyncFileSizeLimit = v }
        if let v = patch.maxSyncFileSizeMib { next.maxSyncFileSizeMib = v }
        if let v = patch.enableExpirationCleanup { next.enableExpirationCleanup = v }
        if let v = patch.imageCleanTimeIndex { next.imageCleanTimeIndex = v }
        if let v = patch.fileCleanTimeIndex { next.fileCleanTimeIndex = v }
        if let v = patch.enableThresholdCleanup { next.enableThresholdCleanup = v }
        if let v = patch.maxStorageMib { next.maxStorageMib = v }
        if let v = patch.cleanupPercentage { next.cleanupPercentage = v }
        if let v = patch.showTutorial { next.showTutorial = v }
        if let v = patch.lastSeenChangelogVersion { next.lastSeenChangelogVersion = v }
        applySnapshot(next)
    }
}
