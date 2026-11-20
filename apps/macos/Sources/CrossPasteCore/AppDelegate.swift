import AppKit
import CrossPasteFFI
import Foundation

@MainActor
public final class AppDelegate: NSObject, NSApplicationDelegate {
    private let launchOptions: LaunchOptions
    private let lifecycle: AppLifecycleController
    private let store: HistoryStore
    private let panelController: FloatingPanelController
    private var hotKeyManager: GlobalHotKeyManager?
    private var statusItem: NSStatusItem?
    private var syncStatusMenuItem: NSMenuItem?
    private var signalSources: [DispatchSourceSignal] = []

    public init(launchOptions: LaunchOptions) {
        self.launchOptions = launchOptions
        self.lifecycle = AppLifecycleController()
        self.store = HistoryStore()
        self.panelController = FloatingPanelController(store: store, lifecycle: lifecycle)
        super.init()
    }

    public func applicationDidFinishLaunching(_ notification: Notification) {
        setupSignalHandlers()
        setupStatusBarItem()
        setupHotKey()

        lifecycle.start { [weak self] state in
            self?.handleStartupState(state)
        }
    }

    public func applicationWillTerminate(_ notification: Notification) {
        hotKeyManager?.unregister()
        panelController.hidePanel(restoreFocus: false)
        lifecycle.shutdownSynchronously()
    }

    private func handleStartupState(_ state: HostLifecycleState) {
        switch state {
        case let .running(syncStatus, _):
            store.updateSyncStatus(syncStatus)
            updateSyncMenuLabel(syncStatus)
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
            button.image = NSImage(systemSymbolName: "doc.on.clipboard", accessibilityDescription: "CrossPaste")
            button.image?.isTemplate = true
            button.toolTip = "CrossPaste (\(GlobalHotKeyManager.defaultDisplayString))"
        }

        let menu = NSMenu()

        let openItem = NSMenuItem(
            title: "Open History (\(GlobalHotKeyManager.defaultDisplayString))",
            action: #selector(toggleHistoryPanel),
            keyEquivalent: ""
        )
        openItem.target = self
        menu.addItem(openItem)

        let syncItem = NSMenuItem(title: "Sync: Starting…", action: nil, keyEquivalent: "")
        syncItem.isEnabled = false
        menu.addItem(syncItem)
        self.syncStatusMenuItem = syncItem

        let accessibilityItem = NSMenuItem(
            title: "Accessibility Settings…",
            action: #selector(openAccessibilitySettings),
            keyEquivalent: ""
        )
        accessibilityItem.target = self
        menu.addItem(accessibilityItem)

        menu.addItem(.separator())

        let quitItem = NSMenuItem(
            title: "Quit CrossPaste",
            action: #selector(quitApplication),
            keyEquivalent: "q"
        )
        quitItem.target = self
        menu.addItem(quitItem)

        item.menu = menu
        self.statusItem = item
    }

    private func updateSyncMenuLabel(_ status: SyncStatus) {
        switch status {
        case let .running(port):
            syncStatusMenuItem?.title = "Sync: Listening on port \(port)"
        case let .unavailable(reason):
            syncStatusMenuItem?.title = "Sync: Unavailable (\(reason))"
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

    @objc private func toggleHistoryPanel() {
        panelController.togglePanel()
    }

    @objc private func openAccessibilitySettings() {
        PasteActionController.openAccessibilitySettings()
    }

    @objc private func quitApplication() {
        NSApp.terminate(nil)
    }
}
