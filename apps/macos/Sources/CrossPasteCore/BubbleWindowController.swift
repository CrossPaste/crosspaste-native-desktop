import AppKit
import CrossPasteFFI
import SwiftUI

/// Transparent borderless non-activating `NSPanel` hosting the `CrossPaste Editor` speech bubble.
///
/// Positioned one window level above the Search Window (matching Kotlin `MacAcrylicEffect(levelOffset = 1)`)
/// so clicking the Search Window while the bubble is open can never stack the Search Window over it.
public final class CrossPasteBubblePanel: NSPanel {
    public var onEscape: (() -> Void)?

    public init(contentRect: NSRect) {
        super.init(
            contentRect: contentRect,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        title = "CrossPaste Editor"
        isFloatingPanel = true
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        isMovable = false
        hidesOnDeactivate = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
    }

    public override var canBecomeKey: Bool { true }
    public override var canBecomeMain: Bool { false }

    public override func cancelOperation(_ sender: Any?) {
        onEscape?()
    }

    public override func keyDown(with event: NSEvent) {
        if event.keyCode == 53 {
            onEscape?()
            return
        }
        super.keyDown(with: event)
    }
}

/// Manages the lifecycle, positioning, modal attention flash, and guarded Rust persistence of the
/// macOS Bubble Editor (`CrossPaste Editor`), 1:1 with Kotlin `BubbleWindow.kt`.
@MainActor
public final class BubbleWindowController: NSObject, NSWindowDelegate {
    public let state = BubbleEditorState()

    /// Invoked when the user closes the bubble via Esc / Close / Save so the Search Window
    /// reclaims keyboard focus (matching Kotlin `SearchWindow.kt` lines 553-564).
    public var onClosed: ((Bool) -> Void)?

    /// Invoked when focus leaves the bubble to an external application (neither Search Window nor
    /// Main Window), so both the bubble and Search Window dismiss together (matching Kotlin
    /// `BubbleWindow.kt` lines 316-322).
    public var onFocusLostToExternalApp: (() -> Void)?

    /// Invoked after a save attempt to display `save_successful` / `save_failed` toast feedback.
    public var onEditOutcome: ((Bool) -> Void)?

    private let localeStore: LocaleStore
    private let panel: CrossPasteBubblePanel
    private var hostingView: NSHostingView<BubbleEditorRootView>?
    private weak var searchPanel: NSPanel?
    private var activeHost: AppHostProtocol?
    private let ioQueue = DispatchQueue(
        label: "com.crosspaste.macos.bubble-editor",
        qos: .userInitiated,
        attributes: .concurrent
    )
    private var loadGeneration: UInt64 = 0
    private var attentionTask: Task<Void, Never>?
    private var gracePeriodTask: Task<Void, Never>?
    private var ignoreFocusLoss = false
    private var isClosing = false

    public var isVisible: Bool { panel.isVisible }
    public var panelFrame: NSRect { panel.frame }
    public var window: NSPanel { panel }

    public init(localeStore: LocaleStore) {
        self.localeStore = localeStore
        self.panel = CrossPasteBubblePanel(
            contentRect: NSRect(origin: .zero, size: BubbleWindowMetrics.windowSize)
        )
        super.init()
        self.panel.delegate = self
        self.panel.onEscape = { [weak self] in
            self?.hide(restoreSearchFocus: true)
        }
        installContentView()
    }

    deinit {
        attentionTask?.cancel()
        gracePeriodTask?.cancel()
    }

    public func updateAppearance(themeMode: ThemeMode, fontFamily: String?) {
        state.themeMode = themeMode
        state.uiFontFamily = fontFamily
        let isDark = FloatingPanelController.resolveIsDark(themeMode: themeMode)
        panel.appearance = NSAppearance(named: isDark ? .darkAqua : .aqua)
    }

    /// Opens the bubble editor for `pasteId` anchored above `searchPanel` at `itemCenterX`.
    public func show(
        pasteId: Int64,
        itemCenterX: CGFloat?,
        searchPanel: NSPanel,
        host: AppHostProtocol,
        themeMode: ThemeMode,
        fontFamily: String?
    ) {
        self.searchPanel = searchPanel
        self.activeHost = host
        isClosing = false
        attentionTask?.cancel()
        state.attentionFlashAlpha = 0

        updateAppearance(themeMode: themeMode, fontFamily: fontFamily)
        panel.level = NSWindow.Level(rawValue: searchPanel.level.rawValue + 1)

        updateAnchor(searchFrame: searchPanel.frame, itemCenterX: itemCenterX)

        loadGeneration &+= 1
        let generation = loadGeneration
        state.pasteId = pasteId
        state.session = nil
        state.loadError = nil
        state.isLoading = true
        state.isSaving = false

        ignoreFocusLoss = true
        gracePeriodTask?.cancel()
        gracePeriodTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 350_000_000)
            guard !Task.isCancelled else { return }
            self?.ignoreFocusLoss = false
        }

        panel.orderFrontRegardless()
        panel.makeKey()
        panel.invalidateShadow()

        ioQueue.async { [weak self] in
            let result: Result<PasteEditSession, Error> = Result {
                try host.loadPasteForEdit(pasteId: pasteId)
            }
            Task { @MainActor [weak self] in
                guard let self, self.loadGeneration == generation, self.panel.isVisible else { return }
                self.state.isLoading = false
                switch result {
                case let .success(session):
                    self.state.session = session
                    self.state.loadError = nil
                case let .failure(error):
                    if let cpError = error as? CrossPasteError {
                        self.state.loadError = AppLifecycleController.describe(cpError)
                    } else {
                        self.state.loadError = error.localizedDescription
                    }
                }
            }
        }
    }

    /// Updates bubble screen position and tail alignment when the search panel resizes or the
    /// edited card's horizontal coordinate changes.
    public func updateAnchor(searchFrame: NSRect, itemCenterX: CGFloat?) {
        let screen = NSScreen.screens.first(where: { $0.frame.intersects(searchFrame) })
            ?? NSScreen.main
            ?? NSScreen.screens.first
        let placement = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: itemCenterX,
            visibleScreenFrame: screen?.visibleFrame
        )
        state.tailCenterFraction = placement.tailCenterFraction
        if panel.frame != placement.frame {
            panel.setFrame(placement.frame, display: true)
            panel.invalidateShadow()
        }
    }

    /// Closes the bubble window. When `restoreSearchFocus` is true, notifies the caller to hand
    /// keyboard focus back to the Search Window.
    public func hide(restoreSearchFocus: Bool) {
        guard panel.isVisible || state.isLoading || state.session != nil else { return }
        isClosing = true
        loadGeneration &+= 1
        attentionTask?.cancel()
        gracePeriodTask?.cancel()
        ignoreFocusLoss = false
        state.attentionFlashAlpha = 0
        state.isLoading = false
        state.isSaving = false
        state.session = nil
        state.loadError = nil
        panel.orderOut(nil)
        isClosing = false
        onClosed?(restoreSearchFocus)
    }

    /// Modal attention cue when the user clicks the blocked Search Window while the bubble is open:
    /// beeps, raises the bubble with focus, and pulses its outline twice (1:1 with Kotlin).
    public func requestAttention() {
        guard panel.isVisible else { return }
        NSSound.beep()
        panel.orderFrontRegardless()
        panel.makeKey()

        attentionTask?.cancel()
        attentionTask = Task { @MainActor [weak self] in
            guard let self else { return }
            let durationSec = Double(BubbleWindowMetrics.attentionFlashMs) / 1000.0
            let sleepNs = BubbleWindowMetrics.attentionFlashMs * 1_000_000
            for _ in 0..<2 {
                guard !Task.isCancelled, self.panel.isVisible else { break }
                withAnimation(.linear(duration: durationSec)) {
                    self.state.attentionFlashAlpha = 1.0
                }
                try? await Task.sleep(nanoseconds: sleepNs)
                guard !Task.isCancelled, self.panel.isVisible else { break }
                withAnimation(.linear(duration: durationSec)) {
                    self.state.attentionFlashAlpha = 0.0
                }
                try? await Task.sleep(nanoseconds: sleepNs)
            }
            self.state.attentionFlashAlpha = 0.0
        }
    }

    // MARK: - NSWindowDelegate

    public func windowDidResignKey(_ notification: Notification) {
        guard panel.isVisible, !isClosing, !ignoreFocusLoss else { return }

        // Defer one run-loop tick so AppKit finishes transferring `keyWindow` to the destination.
        DispatchQueue.main.async { [weak self] in
            guard let self, self.panel.isVisible, !self.isClosing, !self.ignoreFocusLoss else { return }
            if self.panel.isKeyWindow {
                return
            }
            if let keyWin = NSApp.keyWindow,
               keyWin === self.searchPanel || keyWin.title == "CrossPaste"
            {
                return
            }
            self.onFocusLostToExternalApp?()
        }
    }

    // MARK: - Content View & Persistence

    private func installContentView() {
        let rootView = BubbleEditorRootView(
            state: state,
            localeStore: localeStore,
            onSaveText: { [weak self] pasteId, text, originalHash, done in
                self?.saveText(pasteId: pasteId, text: text, originalHash: originalHash, completion: done)
            },
            onSaveRichText: { [weak self] pasteId, doc, originalHash, done in
                self?.saveRichText(pasteId: pasteId, document: doc, originalHash: originalHash, completion: done)
            },
            onClose: { [weak self] in
                self?.hide(restoreSearchFocus: true)
            }
        )
        let hosting = NSHostingView(rootView: rootView)
        hosting.sizingOptions = []
        hosting.frame = NSRect(origin: .zero, size: BubbleWindowMetrics.windowSize)
        hosting.autoresizingMask = [.width, .height]
        panel.contentView = hosting
        hostingView = hosting
    }

    func saveText(
        pasteId: Int64,
        text: String,
        originalHash: String,
        completion: @escaping @MainActor (Bool) -> Void
    ) {
        guard let host = activeHost else {
            onEditOutcome?(false)
            completion(false)
            return
        }
        let generation = loadGeneration
        state.isSaving = true
        ioQueue.async { [weak self] in
            let saved: Bool
            do {
                let outcome = try host.updatePasteTextContent(
                    pasteId: pasteId,
                    text: text,
                    originalContentHash: originalHash
                )
                saved = outcome == .updated
            } catch {
                saved = false
            }
            Task { @MainActor [weak self] in
                guard let self, self.loadGeneration == generation, self.panel.isVisible else {
                    return
                }
                self.state.isSaving = false
                self.onEditOutcome?(saved)
                completion(saved)
            }
        }
    }

    func saveRichText(
        pasteId: Int64,
        document: RichTextDocument,
        originalHash: String,
        completion: @escaping @MainActor (Bool) -> Void
    ) {
        guard let host = activeHost else {
            onEditOutcome?(false)
            completion(false)
            return
        }
        let generation = loadGeneration
        state.isSaving = true
        ioQueue.async { [weak self] in
            let saved: Bool
            do {
                let outcome = try host.updatePasteRichTextContent(
                    pasteId: pasteId,
                    document: document,
                    originalContentHash: originalHash
                )
                saved = outcome == .updated
            } catch {
                saved = false
            }
            Task { @MainActor [weak self] in
                guard let self, self.loadGeneration == generation, self.panel.isVisible else {
                    return
                }
                self.state.isSaving = false
                self.onEditOutcome?(saved)
                completion(saved)
            }
        }
    }
}
