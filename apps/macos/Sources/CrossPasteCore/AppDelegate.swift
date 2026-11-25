import AppKit
import CrossPasteFFI
import Foundation

/// Action triggered by clicking the macOS menu bar status item.
public enum StatusBarClickAction: Equatable, Sendable {
    case togglePanel
    case showMenu
}

/// Pure event router for status bar clicks: primary click toggles the search window,
/// secondary click (or Control-click) opens the context menu.
public enum StatusBarClickRouter {
    public static func action(
        for eventType: NSEvent.EventType?,
        modifierFlags: NSEvent.ModifierFlags
    ) -> StatusBarClickAction {
        switch eventType {
        case .rightMouseUp, .rightMouseDown:
            return .showMenu
        case .leftMouseUp where modifierFlags.contains(.control),
             .leftMouseDown where modifierFlags.contains(.control):
            return .showMenu
        default:
            return .togglePanel
        }
    }
}

/// Loads the CrossPaste full-color macOS application icon (`AppIcon.icns` from the `.app` bundle
/// or `crosspaste_mac.png` from the app / SwiftPM resource bundle) for the Dock, app switcher,
/// and system dialogs.
public enum AppIconLoader {
    public static func loadAppIcon() -> NSImage? {
        if let url = Bundle.main.url(forResource: "AppIcon", withExtension: "icns"),
           let image = makeAppIconImage(from: url)
        {
            return image
        }
        if let url = Bundle.main.url(forResource: "crosspaste_mac", withExtension: "png"),
           let image = makeAppIconImage(from: url)
        {
            return image
        }
        if let url = Bundle.module.url(forResource: "crosspaste_mac", withExtension: "png"),
           let image = makeAppIconImage(from: url)
        {
            return image
        }
        return nil
    }

    @MainActor
    public static func applyApplicationIcon(to app: NSApplication? = nil) {
        guard let targetApp = app ?? NSApp, let icon = loadAppIcon() else { return }
        targetApp.applicationIconImage = icon
    }

    private static func makeAppIconImage(from url: URL) -> NSImage? {
        guard let image = NSImage(contentsOf: url), image.isValid else {
            return nil
        }
        image.isTemplate = false
        image.accessibilityDescription = "CrossPaste"
        return image
    }
}

/// Loads the CrossPaste monochrome menu bar template icon from the app or SwiftPM resource bundle.
public enum TrayIconLoader {
    public static let iconPointSize = NSSize(width: 18, height: 18)

    public static func loadMenuBarIcon() -> NSImage? {
        if let url = Bundle.main.url(forResource: "crosspaste_mac_tray", withExtension: "png"),
           let image = makeTemplateImage(from: url)
        {
            return image
        }
        if let url = Bundle.module.url(forResource: "crosspaste_mac_tray", withExtension: "png"),
           let image = makeTemplateImage(from: url)
        {
            return image
        }
        let fallback = NSImage(systemSymbolName: "doc.on.clipboard", accessibilityDescription: "CrossPaste")
        fallback?.isTemplate = true
        return fallback
    }

    private static func makeTemplateImage(from url: URL) -> NSImage? {
        guard let image = NSImage(contentsOf: url) else {
            return nil
        }
        image.size = iconPointSize
        image.isTemplate = true
        image.accessibilityDescription = "CrossPaste"
        return image
    }
}

@MainActor
public final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let launchOptions: LaunchOptions
    private let lifecycle: AppLifecycleController
    private let localeStore: LocaleStore
    private let settingsStore: SettingsStore
    private let devicesStore: DevicesStore
    private let notificationStore: NotificationStore
    private let store: HistoryStore
    private let panelController: FloatingPanelController
    private let mainWindowController: MainWindowController
    private var hotKeyManager: GlobalHotKeyManager?
    private var statusItem: NSStatusItem?
    private var statusMenu: NSMenu?
    private var openHistoryMenuItem: NSMenuItem?
    private var openMainWindowMenuItem: NSMenuItem?
    private var syncStatusMenuItem: NSMenuItem?
    private var accessibilityMenuItem: NSMenuItem?
    private var quitMenuItem: NSMenuItem?
    private var lastSyncStatus: SyncStatus?
    private var signalSources: [DispatchSourceSignal] = []

    public init(launchOptions: LaunchOptions) {
        self.launchOptions = launchOptions
        self.lifecycle = AppLifecycleController()
        self.localeStore = LocaleStore()
        self.settingsStore = SettingsStore()
        self.devicesStore = DevicesStore()
        self.notificationStore = NotificationStore()
        self.store = HistoryStore(localeStore: localeStore)
        self.panelController = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            notificationStore: notificationStore
        )
        self.mainWindowController = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore,
            notificationStore: notificationStore
        )
        super.init()
        self.localeStore.onLocaleChanged = { [weak self] _ in
            self?.refreshLocalizedMenuTitles()
            self?.store.refreshRelativeTimes()
        }
        self.settingsStore.onSettingsChanged = { [weak self] next in
            self?.panelController.updateConfiguredHeight(CGFloat(next.searchWindowHeight))
            self?.store.updateUIFontURI(next.font)
            self?.panelController.updateUIFontFamily(CrossPasteFontResolver.familyName(fromURI: next.font))
            self?.store.updateThemeMode(next.themeMode)
            self?.panelController.updateThemeMode(next.themeMode)
            self?.mainWindowController.refreshDockPolicy()
        }
        self.devicesStore.onRequestShowMainWindow = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show(trigger: .system)
        }
        self.panelController.onOpenSettings = { [weak self] in
            self?.mainWindowController.show(route: .settings)
        }
        self.mainWindowController.onPreviewSearchWindowHeight = { [weak self] height in
            self?.panelController.showHeightPreview(height: height)
        }
        self.mainWindowController.onEndSearchWindowHeightPreview = { [weak self] in
            guard let self else { return }
            self.panelController.hideHeightPreview(
                restoringHeight: CGFloat(self.settingsStore.snapshot.searchWindowHeight)
            )
        }
        self.mainWindowController.onQuitApplication = {
            NSApp.terminate(nil)
        }
    }

    public func applicationDidFinishLaunching(_ notification: Notification) {
        AppIconLoader.applyApplicationIcon()
        setupSignalHandlers()
        setupStatusBarItem()
        setupHotKey()

        lifecycle.start { [weak self] state in
            self?.handleStartupState(state)
        }
    }

    public func applicationWillTerminate(_ notification: Notification) {
        hotKeyManager?.unregister()
        mainWindowController.hide()
        panelController.hidePanel(restoreFocus: false)
        notificationStore.detach()
        devicesStore.detach()
        settingsStore.detach()
        localeStore.detach()
        lifecycle.shutdownSynchronously()
    }

    private func handleStartupState(_ state: HostLifecycleState) {
        switch state {
        case let .running(syncStatus, _):
            if let host = lifecycle.activeHost {
                localeStore.attach(host: host)
                settingsStore.attach(host: host)
                notificationStore.attach(host: host)
                devicesStore.attach(host: host)
            }
            store.updateThemeMode(settingsStore.snapshot.themeMode)
            panelController.updateThemeMode(settingsStore.snapshot.themeMode)
            store.updateSyncStatus(syncStatus)
            updateSyncMenuLabel(syncStatus)
            refreshLocalizedMenuTitles()
            if !launchOptions.startMinimized {
                panelController.showPanel()
            }

        case let .alreadyRunning(runningPid):
            let message = AppLifecycleController.describe(.AlreadyRunning(runningPid: runningPid))
            fputs("CrossPaste: \(message)\n", stderr)
            if !launchOptions.startMinimized {
                showDiagnosticAlert(title: "CrossPaste Is Already Running", message: message)
            }
            NSApp.terminate(nil)

        case let .failed(message):
            fputs("CrossPaste startup failed: \(message)\n", stderr)
            showDiagnosticAlert(title: "CrossPaste Failed to Start", message: message)
            NSApp.terminate(nil)

        case .idle, .starting, .stopped:
            break
        }
    }

    private func setupStatusBarItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        if let button = item.button {
            button.image = TrayIconLoader.loadMenuBarIcon()
            button.toolTip = "CrossPaste (\(GlobalHotKeyManager.defaultDisplayString))"
            button.target = self
            button.action = #selector(handleStatusItemClick(_:))
            button.sendAction(on: [.leftMouseUp, .rightMouseUp])
        }

        let menu = NSMenu()
        menu.delegate = self

        let openItem = NSMenuItem(
            title: "\(localeStore.t("open_search_window")) (\(GlobalHotKeyManager.defaultDisplayString))",
            action: #selector(toggleHistoryPanel),
            keyEquivalent: ""
        )
        openItem.target = self
        menu.addItem(openItem)
        self.openHistoryMenuItem = openItem

        let openMainItem = NSMenuItem(
            title: localeStore.t("settings"),
            action: #selector(openMainWindowSettings),
            keyEquivalent: ","
        )
        openMainItem.target = self
        menu.addItem(openMainItem)
        self.openMainWindowMenuItem = openMainItem

        let syncItem = NSMenuItem(
            title: formattedSyncMenuTitle(for: lastSyncStatus),
            action: nil,
            keyEquivalent: ""
        )
        syncItem.isEnabled = false
        menu.addItem(syncItem)
        self.syncStatusMenuItem = syncItem

        let accessibilityItem = NSMenuItem(
            title: localeStore.t("accessibility_permission_btn"),
            action: #selector(openAccessibilitySettings),
            keyEquivalent: ""
        )
        accessibilityItem.target = self
        menu.addItem(accessibilityItem)
        self.accessibilityMenuItem = accessibilityItem

        menu.addItem(.separator())

        let quitItem = NSMenuItem(
            title: localeStore.t("quit"),
            action: #selector(quitApplication),
            keyEquivalent: "q"
        )
        quitItem.target = self
        menu.addItem(quitItem)
        self.quitMenuItem = quitItem

        self.statusMenu = menu
        self.statusItem = item
        self.panelController.statusItemScreenFrameProvider = { [weak item] in
            item?.button?.window?.frame
        }
    }

    private func refreshLocalizedMenuTitles() {
        openHistoryMenuItem?.title = "\(localeStore.t("open_search_window")) (\(GlobalHotKeyManager.defaultDisplayString))"
        openMainWindowMenuItem?.title = localeStore.t("settings")
        syncStatusMenuItem?.title = formattedSyncMenuTitle(for: lastSyncStatus)
        accessibilityMenuItem?.title = localeStore.t("accessibility_permission_btn")
        quitMenuItem?.title = localeStore.t("quit")
        statusMenu?.userInterfaceLayoutDirection = localeStore.appKitLayoutDirection
    }

    private func formattedSyncMenuTitle(for status: SyncStatus?) -> String {
        let syncLabel = localeStore.t("sync")
        guard let status else {
            return "\(syncLabel): \(localeStore.t("sync_status_connecting"))…"
        }
        switch status {
        case let .running(port):
            return "\(syncLabel): \(localeStore.t("port")) \(port)"
        case let .unavailable(reason):
            return "\(syncLabel): \(localeStore.t("sync_status_disconnected")) (\(reason))"
        }
    }

    public func menuDidClose(_ menu: NSMenu) {
        if menu === statusMenu {
            statusItem?.menu = nil
        }
    }

    @objc private func handleStatusItemClick(_ sender: Any?) {
        let event = NSApp.currentEvent
        let action = StatusBarClickRouter.action(
            for: event?.type,
            modifierFlags: event?.modifierFlags ?? []
        )
        switch action {
        case .togglePanel:
            panelController.togglePanel()
        case .showMenu:
            panelController.hidePanel(restoreFocus: false)
            guard let statusItem, let statusMenu else { return }
            statusItem.menu = statusMenu
            statusItem.button?.performClick(nil)
            // Ensure menu is cleared if performClick did not present synchronously.
            if statusItem.menu === statusMenu {
                statusItem.menu = nil
            }
        }
    }

    private func updateSyncMenuLabel(_ status: SyncStatus) {
        lastSyncStatus = status
        syncStatusMenuItem?.title = formattedSyncMenuTitle(for: status)
    }

    private func setupHotKey() {
        let manager = GlobalHotKeyManager { [weak self] in
            Task { @MainActor [weak self] in
                self?.panelController.togglePanel()
            }
        }
        if !manager.register() {
            fputs("CrossPaste: failed to register global hotkey \(GlobalHotKeyManager.defaultDisplayString)\n", stderr)
        }
        self.hotKeyManager = manager
    }

    private func setupSignalHandlers() {
        for sig in [SIGINT, SIGTERM] {
            signal(sig, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: sig, queue: .main)
            source.setEventHandler {
                NSApp.terminate(nil)
            }
            source.resume()
            signalSources.append(source)
        }
    }

    private func showDiagnosticAlert(title: String, message: String) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = title
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
    }

    @objc private func toggleHistoryPanel() {
        panelController.togglePanel()
    }

    @objc private func openMainWindowSettings() {
        panelController.hidePanel(restoreFocus: false)
        mainWindowController.show(route: .settings)
    }

    @objc private func openAccessibilitySettings() {
        PasteActionController.openAccessibilitySettings()
    }

    @objc private func quitApplication() {
        NSApp.terminate(nil)
    }
}
