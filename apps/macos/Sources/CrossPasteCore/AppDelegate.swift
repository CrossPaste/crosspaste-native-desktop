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
    private let pastePanelController: PastePanelWindowController
    private var hotKeyManager: GlobalHotKeyManager?
    private var statusItem: NSStatusItem?
    private var statusMenu: NSMenu?
    private var trayMenuItemsByEntry: [TrayMenuEntry: NSMenuItem] = [:]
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
        self.pastePanelController = PastePanelWindowController(
            lifecycle: lifecycle,
            localeStore: localeStore,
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
            self?.pastePanelController.applySettings(
                showButton: next.showPastePanelButton,
                buttonSize: next.pastePanelButtonSize,
                themeMode: next.themeMode,
                fontURI: next.font
            )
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
        self.pastePanelController.onShowMainWindow = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show()
        }
        self.pastePanelController.onOpenSettings = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show(route: .settings)
        }
        self.pastePanelController.onOpenShortcutKeys = { [weak self] in
            self?.panelController.hidePanel(restoreFocus: false)
            self?.mainWindowController.show(route: .shortcutKeys)
        }
        self.pastePanelController.onHideButtonRequested = { [weak self] in
            self?.settingsStore.update(SettingsPatch(showPastePanelButton: false))
        }
        self.pastePanelController.onQuitApplication = {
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
        pastePanelController.shutdown()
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
            let currentSettings = settingsStore.snapshot
            store.updateThemeMode(currentSettings.themeMode)
            panelController.updateThemeMode(currentSettings.themeMode)
            store.updateUIFontURI(currentSettings.font)
            panelController.updateUIFontFamily(CrossPasteFontResolver.familyName(fromURI: currentSettings.font))
            store.updateSyncStatus(syncStatus)
            pastePanelController.applySettings(
                showButton: currentSettings.showPastePanelButton,
                buttonSize: currentSettings.pastePanelButtonSize,
                themeMode: currentSettings.themeMode,
                fontURI: currentSettings.font
            )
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
            button.toolTip = "CrossPaste"
            button.target = self
            button.action = #selector(handleStatusItemClick(_:))
            button.sendAction(on: [.leftMouseUp, .rightMouseUp])
        }

        let menu = NSMenu()
        menu.delegate = self
        var itemsByEntry: [TrayMenuEntry: NSMenuItem] = [:]

        for entry in TrayMenuEntry.macOSOrderedEntries {
            switch entry {
            case .separator:
                menu.addItem(.separator())
            case .devices:
                let menuItem = makeTrayMenuItem(
                    key: "devices",
                    action: #selector(openMainWindowDevices)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .settings:
                let menuItem = makeTrayMenuItem(
                    key: "settings",
                    action: #selector(openMainWindowSettings),
                    keyEquivalent: ","
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .extension:
                let menuItem = makeTrayMenuItem(
                    key: "extension",
                    action: #selector(openMainWindowExtension)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .shortcutKeys:
                let menuItem = makeTrayMenuItem(
                    key: "shortcut_keys",
                    action: #selector(openMainWindowShortcutKeys)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .about:
                let menuItem = makeTrayMenuItem(
                    key: "about",
                    action: #selector(openMainWindowAbout)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .checkForUpdates:
                let menuItem = makeTrayMenuItem(
                    key: "check_for_updates",
                    action: #selector(openCheckForUpdates)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .faq:
                let menuItem = makeTrayMenuItem(
                    key: "faq",
                    action: #selector(openFaq)
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            case .quit:
                let menuItem = makeTrayMenuItem(
                    key: "quit",
                    action: #selector(quitApplication),
                    keyEquivalent: "q"
                )
                menu.addItem(menuItem)
                itemsByEntry[entry] = menuItem
            }
        }

        self.trayMenuItemsByEntry = itemsByEntry
        self.statusMenu = menu
        self.statusItem = item
        self.panelController.statusItemScreenFrameProvider = { [weak item] in
            item?.button?.window?.frame
        }
    }

    private func makeTrayMenuItem(
        key: String,
        action: Selector,
        keyEquivalent: String = ""
    ) -> NSMenuItem {
        let menuItem = NSMenuItem(
            title: localeStore.t(key),
            action: action,
            keyEquivalent: keyEquivalent
        )
        menuItem.target = self
        return menuItem
    }

    private func refreshLocalizedMenuTitles() {
        for (entry, menuItem) in trayMenuItemsByEntry {
            if let key = entry.localizationKey {
                menuItem.title = localeStore.t(key)
            }
        }
        statusMenu?.userInterfaceLayoutDirection = localeStore.appKitLayoutDirection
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
            // Mirror Kotlin `TrayView.kt`: hide Main Window first on macOS before toggling Search.
            mainWindowController.hide()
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

    private func openMainWindow(route: MainWindowRoute) {
        panelController.hidePanel(restoreFocus: false)
        mainWindowController.show(route: route)
    }

    @objc private func openMainWindowDevices() {
        openMainWindow(route: .devices)
    }

    @objc private func openMainWindowSettings() {
        openMainWindow(route: .settings)
    }

    @objc private func openMainWindowExtension() {
        openMainWindow(route: .extension)
    }

    @objc private func openMainWindowShortcutKeys() {
        openMainWindow(route: .shortcutKeys)
    }

    @objc private func openMainWindowAbout() {
        openMainWindow(route: .about)
    }

    @objc private func openCheckForUpdates() {
        if let url = URL(string: CrossPasteWebURLBuilder.releasesURL) {
            NSWorkspace.shared.open(url)
        }
    }

    @objc private func openFaq() {
        if let url = CrossPasteWebURLBuilder.faqURL(localeCode: localeStore.snapshot.locale) {
            NSWorkspace.shared.open(url)
        }
    }

    @objc private func quitApplication() {
        NSApp.terminate(nil)
    }
}
