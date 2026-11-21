import AppKit
import CrossPasteFFI
import SwiftUI

/// Non-activating floating NSPanel configured at initialization with the public `.nonactivatingPanel`
/// style mask so it can accept keyboard input and IME composition without activating the host app.
public final class CrossPastePanel: NSPanel {
    public init(contentRect: NSRect) {
        super.init(
            contentRect: contentRect,
            styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        isFloatingPanel = true
        level = .floating
        titleVisibility = .hidden
        titlebarAppearsTransparent = true
        standardWindowButton(.closeButton)?.isHidden = true
        standardWindowButton(.miniaturizeButton)?.isHidden = true
        standardWindowButton(.zoomButton)?.isHidden = true
        isMovableByWindowBackground = false
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        backgroundColor = .clear
        isOpaque = false
        hasShadow = true
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
    }

    public override var canBecomeKey: Bool { true }
    public override var canBecomeMain: Bool { false }
}

@MainActor
public final class FloatingPanelController: NSObject, NSWindowDelegate {
    public let store: HistoryStore

    private let lifecycle: AppLifecycleController
    private let pasteController: PasteActionController
    private let permissionChecker: AccessibilityPermissionChecking
    private let fallbackHUD: FallbackHUD
    private let panel: CrossPastePanel

    private var hostingView: NSHostingView<HistoryPanelView>?
    private var previousApp: NSRunningApplication?
    private var outsideClickMonitor: Any?
    private var localKeyMonitor: Any?
    private var localFlagsMonitor: Any?
    private var focusToken: Int = 0

    public var isVisible: Bool {
        panel.isVisible
    }

    public init(
        store: HistoryStore,
        lifecycle: AppLifecycleController,
        pasteController: PasteActionController? = nil,
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        fallbackHUD: FallbackHUD? = nil
    ) {
        self.store = store
        self.lifecycle = lifecycle
        self.pasteController = pasteController ?? PasteActionController()
        self.permissionChecker = permissionChecker
        self.fallbackHUD = fallbackHUD ?? FallbackHUD()
        self.panel = CrossPastePanel(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        )
        super.init()
        self.panel.delegate = self
        rebuildContentView()
    }

    public func togglePanel() {
        if panel.isVisible {
            hidePanel(restoreFocus: true)
        } else {
            showPanel()
        }
    }

    public func showPanel() {
        guard let host = lifecycle.activeHost else {
            fallbackHUD.show(message: "CrossPaste is still starting…")
            return
        }

        if !panel.isVisible {
            capturePreviousApplication()
        }

        store.activateSubscription(host: host)
        positionPanelAtBottomOfActiveScreen(height: store.searchWindowHeight)

        focusToken &+= 1
        rebuildContentView()

        panel.orderFrontRegardless()
        panel.makeKey()
        installOutsideClickMonitor()
        installLocalKeyMonitors()
    }

    public func hidePanel(restoreFocus: Bool) {
        removeOutsideClickMonitor()
        removeLocalKeyMonitors()
        store.deactivateSubscription()
        panel.orderOut(nil)

        let targetApp = previousApp
        previousApp = nil
        if restoreFocus, let targetApp, !targetApp.isTerminated {
            targetApp.activate(options: [])
        }
    }

    public func windowDidResignKey(_ notification: Notification) {
        // Don't dismiss the panel when its own sheet (detail preview) becomes key.
        if panel.attachedSheet != nil {
            return
        }
        if panel.isVisible {
            hidePanel(restoreFocus: false)
        }
    }

    private func capturePreviousApplication() {
        let myPid = ProcessInfo.processInfo.processIdentifier
        if let frontmost = NSWorkspace.shared.frontmostApplication,
           frontmost.processIdentifier != myPid
        {
            previousApp = frontmost
        }
    }

    private func positionPanelAtBottomOfActiveScreen(height: CGFloat) {
        let mouseLocation = NSEvent.mouseLocation
        let screen = NSScreen.screens.first(where: { NSMouseInRect(mouseLocation, $0.frame, false) })
            ?? NSScreen.main
            ?? NSScreen.screens.first
        guard let screenFrame = screen?.frame else { return }

        let targetFrame = SearchWindowMetrics.bottomDockedFrame(
            screenFrame: screenFrame,
            searchWindowHeight: height
        )
        panel.setFrame(targetFrame, display: true)
    }

    private func rebuildContentView() {
        let rootView = HistoryPanelView(
            store: store,
            focusToken: focusToken,
            previousAppName: previousApp?.localizedName,
            isAccessibilityTrusted: permissionChecker.isAccessibilityTrusted(),
            onSelectPaste: { [weak self] pasteId, mode in
                self?.handlePasteSelection(pasteId: pasteId, mode: mode)
            },
            onClose: { [weak self] in
                self?.hidePanel(restoreFocus: true)
            },
            onOpenAccessibilitySettings: {
                PasteActionController.openAccessibilitySettings()
            }
        )

        if let hostingView {
            hostingView.rootView = rootView
        } else {
            let hosting = NSHostingView(rootView: rootView)
            panel.contentView = hosting
            hostingView = hosting
        }
    }

    private func handlePasteSelection(pasteId: Int64, mode: PasteWriteMode) {
        guard store.isSnapshotCurrent, let host = lifecycle.activeHost else { return }
        let targetApp = previousApp

        pasteController.performPaste(
            pasteId: pasteId,
            mode: mode,
            host: host,
            onBeforeFocusRestore: { [weak self] in
                self?.hidePanel(restoreFocus: false)
            },
            restoreFocus: {
                guard let targetApp, !targetApp.isTerminated else { return false }
                if NSWorkspace.shared.frontmostApplication?.processIdentifier == targetApp.processIdentifier {
                    return true
                }
                return targetApp.activate(options: [])
            },
            isTargetFrontmost: {
                guard let targetApp, !targetApp.isTerminated else { return false }
                return NSWorkspace.shared.frontmostApplication?.processIdentifier == targetApp.processIdentifier
            },
            onComplete: { [weak self] result in
                guard let self else { return }
                switch result {
                case .pastedAutomatically:
                    break
                case .copiedManualPasteRequired:
                    let message = self.permissionChecker.isAccessibilityTrusted()
                        ? "Copied to clipboard — press ⌘V to paste (previous app could not be focused)"
                        : "Copied to clipboard — press ⌘V to paste (Accessibility permission not granted)"
                    self.fallbackHUD.show(message: message)
                case let .failed(message):
                    self.store.bannerMessage = message
                    self.fallbackHUD.show(message: message)
                }
            }
        )
    }

    private func installLocalKeyMonitors() {
        removeLocalKeyMonitors()

        localFlagsMonitor = NSEvent.addLocalMonitorForEvents(matching: .flagsChanged) { [weak self] event in
            Task { @MainActor [weak self] in
                guard let self, self.panel.isVisible else { return }
                let ctrlPressed = event.modifierFlags.contains(.control)
                if self.store.showTop9Badges != ctrlPressed {
                    self.store.showTop9Badges = ctrlPressed
                }
            }
            return event
        }

        localKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self, self.panel.isVisible else { return event }
            let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)

            // Ctrl+1..9: quick paste top-9 card directly (matching SidePasteboardContentView.kt)
            if mods == .control,
               let chars = event.charactersIgnoringModifiers,
               let digit = Int(chars),
               (1...9).contains(digit)
            {
                let index = digit - 1
                if index < self.store.items.count {
                    let pasteId = self.store.items[index].id
                    self.handlePasteSelection(pasteId: pasteId, mode: .default)
                    return nil
                }
            }

            // Ctrl+N / Ctrl+P: next / previous card (matching SearchWindowKeys.kt)
            if mods == .control, let chars = event.charactersIgnoringModifiers?.lowercased() {
                if chars == "n" {
                    self.store.moveSelection(delta: 1)
                    return nil
                }
                if chars == "p" {
                    self.store.moveSelection(delta: -1)
                    return nil
                }
            }

            // Cmd+Y: open on-demand detail preview for selected card
            if mods == .command, event.charactersIgnoringModifiers?.lowercased() == "y" {
                if let selected = self.store.selectedCard {
                    self.store.openDetail(pasteId: selected.id)
                    return nil
                }
            }

            // Cmd+Backspace: delete selected card
            if mods == .command, event.keyCode == 51 {
                if let selected = self.store.selectedCard {
                    self.store.deletePaste(pasteId: selected.id)
                    return nil
                }
            }

            return event
        }
    }

    private func removeLocalKeyMonitors() {
        if let monitor = localKeyMonitor {
            NSEvent.removeMonitor(monitor)
            localKeyMonitor = nil
        }
        if let monitor = localFlagsMonitor {
            NSEvent.removeMonitor(monitor)
            localFlagsMonitor = nil
        }
    }

    private func installOutsideClickMonitor() {
        removeOutsideClickMonitor()
        outsideClickMonitor = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown]) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self, self.panel.isVisible, self.panel.attachedSheet == nil else { return }
                let clickLocation = NSEvent.mouseLocation
                if !self.panel.frame.contains(clickLocation) {
                    self.hidePanel(restoreFocus: false)
                }
            }
        }
    }

    private func removeOutsideClickMonitor() {
        if let monitor = outsideClickMonitor {
            NSEvent.removeMonitor(monitor)
            outsideClickMonitor = nil
        }
    }
}
