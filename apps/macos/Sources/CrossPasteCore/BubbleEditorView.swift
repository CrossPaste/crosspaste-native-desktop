import AppKit
import CrossPasteFFI
import SwiftUI

/// Observable state owned by `BubbleWindowController` and rendered by `BubbleEditorRootView`.
@MainActor
public final class BubbleEditorState: ObservableObject {
    @Published public var pasteId: Int64 = 0
    @Published public var isLoading: Bool = false
    @Published public var session: PasteEditSession?
    @Published public var loadError: String?
    @Published public var isSaving: Bool = false
    @Published public var tailCenterFraction: CGFloat = 0.5
    @Published public var attentionFlashAlpha: Double = 0
    @Published public var themeMode: ThemeMode = .system
    @Published public var uiFontFamily: String?

    public init() {}
}

/// Root SwiftUI view rendered inside `CrossPasteBubblePanel` (1:1 with Kotlin `BubbleWindowContent`).
public struct BubbleEditorRootView: View {
    @ObservedObject public var state: BubbleEditorState
    @ObservedObject public var localeStore: LocaleStore
    public let onSaveText: (Int64, String, String, @escaping @MainActor (Bool) -> Void) -> Void
    public let onSaveRichText: (Int64, RichTextDocument, String, @escaping @MainActor (Bool) -> Void) -> Void
    public let onClose: () -> Void

    @Environment(\.colorScheme) private var systemColorScheme

    private var theme: CrossPasteTheme {
        let isDark = CrossPasteFFI.resolveIsDark(
            themeMode: state.themeMode,
            isSystemDark: systemColorScheme == .dark
        )
        return CrossPasteTheme.resolve(isDark: isDark, fontFamily: state.uiFontFamily)
    }

    private var preferredScheme: ColorScheme? {
        switch state.themeMode {
        case .light: return .light
        case .dark: return .dark
        case .system: return nil
        }
    }

    public init(
        state: BubbleEditorState,
        localeStore: LocaleStore,
        onSaveText: @escaping (Int64, String, String, @escaping @MainActor (Bool) -> Void) -> Void,
        onSaveRichText: @escaping (Int64, RichTextDocument, String, @escaping @MainActor (Bool) -> Void) -> Void,
        onClose: @escaping () -> Void
    ) {
        self.state = state
        self.localeStore = localeStore
        self.onSaveText = onSaveText
        self.onSaveRichText = onSaveRichText
        self.onClose = onClose
    }

    public var body: some View {
        let activeTheme = theme
        let shape = BubbleShape(tailCenterFraction: state.tailCenterFraction)

        ZStack {
            shape
                .fill(activeTheme.surface)

            Group {
                if state.isLoading {
                    ProgressView()
                        .controlSize(.regular)
                } else if let error = state.loadError {
                    VStack(spacing: 10) {
                        CrossPasteIconView(.warningFilled, size: 24)
                            .foregroundStyle(activeTheme.error)
                        Text(error)
                            .font(activeTheme.font(size: 13))
                            .foregroundStyle(activeTheme.onSurfaceVariant)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, 24)
                        Button(localeStore.t("close"), action: onClose)
                            .controlSize(.small)
                    }
                } else if let session = state.session {
                    switch session.kind {
                    case .text:
                        PasteTextBubbleEditorView(
                            session: session,
                            isSaving: state.isSaving,
                            localeStore: localeStore,
                            onSave: { newText, done in
                                onSaveText(session.pasteId, newText, session.originalContentHash, done)
                            },
                            onClose: onClose
                        )
                        .id("\(session.pasteId)-\(session.originalContentHash)")
                    case .html:
                        PasteHtmlBubbleEditorView(
                            session: session,
                            isSaving: state.isSaving,
                            localeStore: localeStore,
                            onSave: { newDoc, done in
                                onSaveRichText(session.pasteId, newDoc, session.originalContentHash, done)
                            },
                            onClose: onClose
                        )
                        .id("\(session.pasteId)-\(session.originalContentHash)")
                    default:
                        EmptyView()
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(.bottom, BubbleWindowMetrics.tailHeight)
            .padding(BubbleWindowMetrics.bodyContentPadding)

            // Subtle hairline border matching the bubble surface silhouette.
            shape
                .stroke(activeTheme.outlineVariant.opacity(0.65), lineWidth: 1)
                .allowsHitTesting(false)

            // Attention flash stroke matching Kotlin `BubbleWindow.kt` (clipped at 2× stroke width).
            if state.attentionFlashAlpha > 0 {
                shape
                    .stroke(
                        activeTheme.primary.opacity(state.attentionFlashAlpha),
                        lineWidth: BubbleWindowMetrics.attentionFlashStrokeWidth * 2
                    )
                    .allowsHitTesting(false)
            }
        }
        .frame(
            width: BubbleWindowMetrics.windowSize.width,
            height: BubbleWindowMetrics.windowSize.height
        )
        .clipShape(shape)
        .environment(\.crossPasteTheme, activeTheme)
        .environment(\.crossPasteFontFamily, activeTheme.fontFamily)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .preferredColorScheme(preferredScheme)
    }
}

// MARK: - Plain Text Editor (`PasteTextEditContentView.kt`)

private struct PasteTextBubbleEditorView: View {
    let session: PasteEditSession
    let isSaving: Bool
    @ObservedObject var localeStore: LocaleStore
    let onSave: (String, @escaping @MainActor (Bool) -> Void) -> Void
    let onClose: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var originalText: String
    @State private var history: EditHistoryStack<String>
    @State private var externalSyncVersion: Int = 0

    init(
        session: PasteEditSession,
        isSaving: Bool,
        localeStore: LocaleStore,
        onSave: @escaping (String, @escaping @MainActor (Bool) -> Void) -> Void,
        onClose: @escaping () -> Void
    ) {
        self.session = session
        self.isSaving = isSaving
        self.localeStore = localeStore
        self.onSave = onSave
        self.onClose = onClose
        let initial = session.text ?? ""
        self._originalText = State(initialValue: initial)
        self._history = State(initialValue: EditHistoryStack(initial: initial))
    }

    private var hasChanges: Bool {
        history.current != originalText && !history.current.isEmpty
    }

    private func triggerSave() {
        guard hasChanges, !isSaving else { return }
        onSave(history.current) { saved in
            if saved {
                originalText = history.current
                history.reset(to: originalText)
                onClose()
            }
        }
    }

    private func performUndo() {
        guard history.undo() != nil else { return }
        externalSyncVersion &+= 1
    }

    private func performRedo() {
        guard history.redo() != nil else { return }
        externalSyncVersion &+= 1
    }

    var body: some View {
        ZStack(alignment: .bottomTrailing) {
            PlainBubbleTextView(
                text: history.current,
                externalSyncVersion: externalSyncVersion,
                font: CrossPasteFontResolver.nsFont(familyName: theme.fontFamily, size: 15, weight: .regular),
                textColor: NSColor(argb: theme.palette.scheme.onSurface),
                insertionPointColor: NSColor(argb: theme.palette.scheme.primary),
                onTextChange: { updated in
                    history.push(updated)
                },
                onUndo: performUndo,
                onRedo: performRedo,
                onSaveShortcut: triggerSave,
                onEscape: onClose
            )
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.surfaceContainerHigh)
            .clipShape(RoundedRectangle(cornerRadius: BubbleWindowMetrics.editorCornerRadius, style: .continuous))
            .padding(.horizontal, BubbleWindowMetrics.editorHorizontalPadding)
            .padding(.top, BubbleWindowMetrics.editorTopPadding)
            .padding(.bottom, BubbleWindowMetrics.editorBottomPadding)

            floatingToolbar
                .padding(.trailing, 12)
                .padding(.bottom, 12)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var floatingToolbar: some View {
        HStack(spacing: 10) {
            HStack(spacing: 2) {
                BubbleToolbarIconButton(
                    icon: .undo,
                    help: "Undo (⌘Z)",
                    isEnabled: history.canUndo,
                    action: performUndo
                )
                BubbleToolbarIconButton(
                    icon: .redo,
                    help: "Redo (⇧⌘Z)",
                    isEnabled: history.canRedo,
                    action: performRedo
                )
                BubbleToolbarIconButton(
                    icon: .close,
                    help: localeStore.t("close"),
                    isEnabled: true,
                    action: onClose
                )
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(theme.surfaceContainerHigh)
            .clipShape(Capsule())
            .overlay(Capsule().strokeBorder(theme.outlineVariant.opacity(0.6), lineWidth: 1))
            .shadow(color: .black.opacity(theme.isDark ? 0.35 : 0.12), radius: 6, y: 2)

            BubbleEditSaveFAB(
                hasChanges: hasChanges && !isSaving,
                help: "\(localeStore.t("save")) (⌘S)",
                action: triggerSave
            )
        }
    }
}

// MARK: - HTML Rich-Text Editor (`PasteHtmlEditContentView.kt`)

private struct PasteHtmlBubbleEditorView: View {
    let session: PasteEditSession
    let isSaving: Bool
    @ObservedObject var localeStore: LocaleStore
    let onSave: (RichTextDocument, @escaping @MainActor (Bool) -> Void) -> Void
    let onClose: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var savedDocument: RichTextDocument
    @State private var currentDocument: RichTextDocument
    @State private var history: EditHistoryStack<RichTextDocument>
    @State private var formattingState = RichTextFormattingState()
    @State private var externalSyncVersion: Int = 0
    @State private var pendingFormatToggle: (id: Int, toggle: RichTextFormatToggle)?
    @State private var debounceTask: Task<Void, Never>?

    init(
        session: PasteEditSession,
        isSaving: Bool,
        localeStore: LocaleStore,
        onSave: @escaping (RichTextDocument, @escaping @MainActor (Bool) -> Void) -> Void,
        onClose: @escaping () -> Void
    ) {
        self.session = session
        self.isSaving = isSaving
        self.localeStore = localeStore
        self.onSave = onSave
        self.onClose = onClose
        let initial = CrossPasteFFI.normalizeRichTextDocument(
            document: session.richDocument ?? RichTextDocument(paragraphs: [RichTextParagraph(runs: [])])
        )
        self._savedDocument = State(initialValue: initial)
        self._currentDocument = State(initialValue: initial)
        self._history = State(initialValue: EditHistoryStack(initial: initial))
    }

    private var hasChanges: Bool {
        currentDocument != savedDocument
    }

    private var canRedo: Bool {
        history.canRedo && currentDocument == history.current
    }

    private func scheduleHistoryPush(_ doc: RichTextDocument) {
        debounceTask?.cancel()
        debounceTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 300_000_000)
            guard !Task.isCancelled else { return }
            history.push(doc)
        }
    }

    private func commitImmediateChange(_ doc: RichTextDocument) {
        debounceTask?.cancel()
        currentDocument = doc
        history.push(doc)
    }

    private func performUndo() {
        debounceTask?.cancel()
        if currentDocument != history.current {
            history.push(currentDocument)
        }
        guard let previous = history.undo() else { return }
        currentDocument = previous
        externalSyncVersion &+= 1
    }

    private func performRedo() {
        guard canRedo else { return }
        debounceTask?.cancel()
        guard let next = history.redo() else { return }
        currentDocument = next
        externalSyncVersion &+= 1
    }

    private func requestFormatToggle(_ toggle: RichTextFormatToggle) {
        let nextId = (pendingFormatToggle?.id ?? 0) &+ 1
        pendingFormatToggle = (nextId, toggle)
    }

    private func triggerSave() {
        guard hasChanges, !isSaving else { return }
        debounceTask?.cancel()
        let docToSave = currentDocument
        onSave(docToSave) { saved in
            if saved {
                savedDocument = docToSave
                history.reset(to: docToSave)
                onClose()
            }
        }
    }

    var body: some View {
        let resolvedColors = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: session.htmlBackgroundArgb,
            theme: theme
        )
        let editorBackground = Color(argb: resolvedColors.backgroundArgb)
        let defaultTextNSColor = NSColor(argb: resolvedColors.defaultTextArgb)
        let baseFont = CrossPasteFontResolver.nsFont(familyName: theme.fontFamily, size: 15, weight: .regular)

        ZStack(alignment: .bottomTrailing) {
            RichBubbleTextView(
                document: currentDocument,
                externalSyncVersion: externalSyncVersion,
                pendingFormatToggle: pendingFormatToggle,
                baseFont: baseFont,
                defaultTextColor: defaultTextNSColor,
                insertionPointColor: defaultTextNSColor,
                onDocumentEdited: { updated, immediate in
                    if updated != currentDocument {
                        history.clearRedo()
                    }
                    currentDocument = updated
                    if immediate {
                        commitImmediateChange(updated)
                    } else {
                        scheduleHistoryPush(updated)
                    }
                },
                onFormattingStateChanged: { nextState in
                    if formattingState != nextState {
                        formattingState = nextState
                    }
                },
                onUndo: performUndo,
                onRedo: performRedo,
                onSaveShortcut: triggerSave,
                onEscape: onClose
            )
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(editorBackground)
            .clipShape(RoundedRectangle(cornerRadius: BubbleWindowMetrics.editorCornerRadius, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: BubbleWindowMetrics.editorCornerRadius, style: .continuous)
                    .strokeBorder(theme.outlineVariant.opacity(0.45), lineWidth: 0.5)
            )
            .padding(.horizontal, BubbleWindowMetrics.editorHorizontalPadding)
            .padding(.top, BubbleWindowMetrics.editorTopPadding)
            .padding(.bottom, BubbleWindowMetrics.editorBottomPadding)

            floatingToolbar
                .padding(.trailing, 12)
                .padding(.bottom, 12)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onDisappear {
            debounceTask?.cancel()
        }
    }

    private var floatingToolbar: some View {
        HStack(spacing: 10) {
            HStack(spacing: 2) {
                BubbleToolbarIconButton(
                    icon: .formatBold,
                    help: "Bold (⌘B)",
                    isEnabled: true,
                    isActive: formattingState.bold
                ) {
                    requestFormatToggle(.bold)
                }
                BubbleToolbarIconButton(
                    icon: .formatItalic,
                    help: "Italic (⌘I)",
                    isEnabled: true,
                    isActive: formattingState.italic
                ) {
                    requestFormatToggle(.italic)
                }
                BubbleToolbarIconButton(
                    icon: .formatUnderlined,
                    help: "Underline (⌘U)",
                    isEnabled: true,
                    isActive: formattingState.underline
                ) {
                    requestFormatToggle(.underline)
                }
                BubbleToolbarIconButton(
                    icon: .formatStrikethrough,
                    help: "Strikethrough",
                    isEnabled: true,
                    isActive: formattingState.strikethrough
                ) {
                    requestFormatToggle(.strikethrough)
                }
                BubbleToolbarIconButton(
                    icon: .undo,
                    help: "Undo (⌘Z)",
                    isEnabled: history.canUndo || currentDocument != history.current,
                    action: performUndo
                )
                BubbleToolbarIconButton(
                    icon: .redo,
                    help: "Redo (⇧⌘Z)",
                    isEnabled: canRedo,
                    action: performRedo
                )
                BubbleToolbarIconButton(
                    icon: .close,
                    help: localeStore.t("close"),
                    isEnabled: true,
                    action: onClose
                )
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(theme.surfaceContainerHigh)
            .clipShape(Capsule())
            .overlay(Capsule().strokeBorder(theme.outlineVariant.opacity(0.6), lineWidth: 1))
            .shadow(color: .black.opacity(theme.isDark ? 0.35 : 0.12), radius: 6, y: 2)

            BubbleEditSaveFAB(
                hasChanges: hasChanges && !isSaving,
                help: "\(localeStore.t("save")) (⌘S)",
                action: triggerSave
            )
        }
    }
}

// MARK: - Floating Toolbar Controls (`EditContentCommon.kt`)

private struct BubbleToolbarIconButton: View {
    let icon: CrossPasteIcon
    let help: String
    let isEnabled: Bool
    var isActive: Bool = false
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(icon, size: 18)
                .foregroundStyle(foregroundColor)
                .frame(width: 34, height: 34)
                .background(
                    Circle()
                        .fill(backgroundColor)
                )
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .focusable(false)
        .disabled(!isEnabled)
        .onHover { isHovered = $0 }
        .help(help)
    }

    private var foregroundColor: Color {
        if !isEnabled {
            return theme.onSurfaceVariant.opacity(0.35)
        }
        if isActive {
            return theme.onPrimaryContainer
        }
        return theme.onSurface
    }

    private var backgroundColor: Color {
        if isActive && isEnabled {
            return theme.primaryContainer
        }
        if isHovered && isEnabled {
            return theme.onSurface.opacity(0.08)
        }
        return Color.clear
    }
}

private struct BubbleEditSaveFAB: View {
    let hasChanges: Bool
    let help: String
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 16, style: .continuous)
        Button(action: action) {
            CrossPasteIconView(.save, size: 22)
                .foregroundStyle(
                    hasChanges ? theme.onPrimaryContainer : theme.onSurfaceVariant.opacity(0.3)
                )
                .frame(width: 52, height: 52)
                .background(
                    shape.fill(hasChanges ? theme.primaryContainer : theme.surfaceVariant)
                        .overlay(
                            shape.fill(
                                hasChanges && isHovered ? theme.onPrimaryContainer.opacity(0.08) : Color.clear
                            )
                        )
                )
                .clipShape(shape)
                .shadow(
                    color: .black.opacity(hasChanges ? (theme.isDark ? 0.42 : 0.18) : 0.08),
                    radius: hasChanges ? 8 : 3,
                    y: hasChanges ? 3 : 1
                )
        }
        .buttonStyle(.plain)
        .focusable(false)
        .disabled(!hasChanges)
        .onHover { isHovered = $0 }
        .help(help)
    }
}

// MARK: - Native AppKit NSTextView Subclass for Shortcuts & IME Safety

private final class BubbleEditorNSTextView: NSTextView {
    var onSaveShortcut: (() -> Void)?
    var onEscape: (() -> Void)?
    var onUndoShortcut: (() -> Void)?
    var onRedoShortcut: (() -> Void)?
    var onToggleFormatShortcut: ((RichTextFormatToggle) -> Void)?

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if hasMarkedText() {
            return super.performKeyEquivalent(with: event)
        }
        let mods = event.modifierFlags.intersection([.command, .control, .option, .shift])
        let chars = event.charactersIgnoringModifiers?.lowercased()

        if mods == .command {
            switch chars {
            case "s":
                onSaveShortcut?()
                return true
            case "z":
                onUndoShortcut?()
                return true
            case "b" where isRichText:
                onToggleFormatShortcut?(.bold)
                return true
            case "i" where isRichText:
                onToggleFormatShortcut?(.italic)
                return true
            case "u" where isRichText:
                onToggleFormatShortcut?(.underline)
                return true
            default:
                break
            }
        } else if mods == [.command, .shift], chars == "z" {
            onRedoShortcut?()
            return true
        }

        return super.performKeyEquivalent(with: event)
    }

    override func cancelOperation(_ sender: Any?) {
        if hasMarkedText() {
            super.cancelOperation(sender)
            return
        }
        onEscape?()
    }
}

// MARK: - Plain Text NSViewRepresentable

private struct PlainBubbleTextView: NSViewRepresentable {
    let text: String
    let externalSyncVersion: Int
    let font: NSFont
    let textColor: NSColor
    let insertionPointColor: NSColor
    let onTextChange: (String) -> Void
    let onUndo: () -> Void
    let onRedo: () -> Void
    let onSaveShortcut: () -> Void
    let onEscape: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = false

        let textView = BubbleEditorNSTextView()
        textView.isEditable = true
        textView.isSelectable = true
        textView.isRichText = false
        textView.importsGraphics = false
        textView.allowsUndo = false
        textView.drawsBackground = false
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.textContainerInset = NSSize(width: 4, height: 6)
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        textView.autoresizingMask = [.width]
        textView.textContainer?.widthTracksTextView = true
        textView.textContainer?.containerSize = NSSize(width: 0, height: CGFloat.greatestFiniteMagnitude)
        textView.font = font
        textView.textColor = textColor
        textView.insertionPointColor = insertionPointColor
        textView.delegate = context.coordinator
        textView.string = text
        textView.setSelectedRange(NSRange(location: 0, length: 0))

        wireCallbacks(textView, coordinator: context.coordinator)

        scrollView.documentView = textView
        context.coordinator.textView = textView
        context.coordinator.lastSyncedVersion = externalSyncVersion
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.parent = self
        guard let textView = context.coordinator.textView else { return }
        wireCallbacks(textView, coordinator: context.coordinator)

        if textView.font != font {
            textView.font = font
        }
        if textView.textColor != textColor {
            textView.textColor = textColor
        }
        if textView.insertionPointColor != insertionPointColor {
            textView.insertionPointColor = insertionPointColor
        }

        if context.coordinator.lastSyncedVersion != externalSyncVersion {
            context.coordinator.lastSyncedVersion = externalSyncVersion
            context.coordinator.isApplyingProgrammaticUpdate = true
            let previousSelection = textView.selectedRange()
            textView.string = text
            let maxLoc = (text as NSString).length
            let clampedLoc = min(previousSelection.location, maxLoc)
            textView.setSelectedRange(NSRange(location: clampedLoc, length: 0))
            context.coordinator.isApplyingProgrammaticUpdate = false
        }

        if !context.coordinator.didAutoFocus {
            context.coordinator.didAutoFocus = true
            DispatchQueue.main.async {
                guard let window = textView.window else { return }
                window.makeFirstResponder(textView)
            }
        }
    }

    private func wireCallbacks(_ textView: BubbleEditorNSTextView, coordinator: Coordinator) {
        textView.onSaveShortcut = { [weak coordinator] in coordinator?.parent.onSaveShortcut() }
        textView.onEscape = { [weak coordinator] in coordinator?.parent.onEscape() }
        textView.onUndoShortcut = { [weak coordinator] in coordinator?.parent.onUndo() }
        textView.onRedoShortcut = { [weak coordinator] in coordinator?.parent.onRedo() }
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: PlainBubbleTextView
        weak var textView: BubbleEditorNSTextView?
        var lastSyncedVersion: Int = 0
        var isApplyingProgrammaticUpdate = false
        var didAutoFocus = false

        init(parent: PlainBubbleTextView) {
            self.parent = parent
        }

        func textDidChange(_ notification: Notification) {
            guard !isApplyingProgrammaticUpdate,
                  let textView = notification.object as? NSTextView
            else {
                return
            }
            if textView.hasMarkedText() {
                return
            }
            parent.onTextChange(textView.string)
        }
    }
}

// MARK: - Rich Text NSViewRepresentable (`NSTextView` + `RichTextAttributedAdapter`)

private struct RichBubbleTextView: NSViewRepresentable {
    let document: RichTextDocument
    let externalSyncVersion: Int
    let pendingFormatToggle: (id: Int, toggle: RichTextFormatToggle)?
    let baseFont: NSFont
    let defaultTextColor: NSColor
    let insertionPointColor: NSColor
    let onDocumentEdited: (RichTextDocument, Bool) -> Void
    let onFormattingStateChanged: (RichTextFormattingState) -> Void
    let onUndo: () -> Void
    let onRedo: () -> Void
    let onSaveShortcut: () -> Void
    let onEscape: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = false

        let textView = BubbleEditorNSTextView()
        textView.isEditable = true
        textView.isSelectable = true
        textView.isRichText = true
        textView.importsGraphics = false
        textView.allowsUndo = false
        textView.usesFontPanel = false
        textView.usesRuler = false
        textView.drawsBackground = false
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.textContainerInset = NSSize(width: 4, height: 6)
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        textView.autoresizingMask = [.width]
        textView.textContainer?.widthTracksTextView = true
        textView.textContainer?.containerSize = NSSize(width: 0, height: CGFloat.greatestFiniteMagnitude)
        textView.insertionPointColor = insertionPointColor
        textView.delegate = context.coordinator

        let initialAttributed = RichTextAttributedAdapter.toAttributedString(
            document: document,
            baseFont: baseFont,
            defaultTextColor: defaultTextColor
        )
        textView.textStorage?.setAttributedString(initialAttributed)
        textView.typingAttributes = RichTextAttributedAdapter.defaultTypingAttributes(
            baseFont: baseFont,
            defaultTextColor: defaultTextColor
        )
        textView.setSelectedRange(NSRange(location: 0, length: 0))

        wireCallbacks(textView, coordinator: context.coordinator)

        scrollView.documentView = textView
        context.coordinator.textView = textView
        context.coordinator.lastSyncedVersion = externalSyncVersion
        context.coordinator.lastThemeSignature = themeSignature()
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.parent = self
        guard let textView = context.coordinator.textView else { return }
        wireCallbacks(textView, coordinator: context.coordinator)

        if textView.insertionPointColor != insertionPointColor {
            textView.insertionPointColor = insertionPointColor
        }

        let currentThemeSignature = themeSignature()
        let needsReload = context.coordinator.lastSyncedVersion != externalSyncVersion
            || context.coordinator.lastThemeSignature != currentThemeSignature

        if needsReload {
            context.coordinator.lastSyncedVersion = externalSyncVersion
            context.coordinator.lastThemeSignature = currentThemeSignature
            context.coordinator.isApplyingProgrammaticUpdate = true
            let previousSelection = textView.selectedRange()
            let updatedAttr = RichTextAttributedAdapter.toAttributedString(
                document: document,
                baseFont: baseFont,
                defaultTextColor: defaultTextColor
            )
            textView.textStorage?.setAttributedString(updatedAttr)
            textView.typingAttributes = RichTextAttributedAdapter.defaultTypingAttributes(
                baseFont: baseFont,
                defaultTextColor: defaultTextColor
            )
            let maxLoc = updatedAttr.length
            let clampedLoc = min(previousSelection.location, maxLoc)
            textView.setSelectedRange(NSRange(location: clampedLoc, length: 0))
            context.coordinator.isApplyingProgrammaticUpdate = false
            context.coordinator.publishFormattingState(for: textView)
        }

        if let pending = pendingFormatToggle, pending.id != context.coordinator.lastHandledToggleId {
            context.coordinator.lastHandledToggleId = pending.id
            context.coordinator.applyToggle(pending.toggle, in: textView)
        }

        if !context.coordinator.didAutoFocus {
            context.coordinator.didAutoFocus = true
            DispatchQueue.main.async {
                guard let window = textView.window else { return }
                window.makeFirstResponder(textView)
                context.coordinator.publishFormattingState(for: textView)
            }
        }
    }

    private func themeSignature() -> String {
        let argb = RichTextAttributedAdapter.srgbArgb(from: defaultTextColor) ?? 0
        return "\(baseFont.fontName)-\(baseFont.pointSize)-\(argb)"
    }

    private func wireCallbacks(_ textView: BubbleEditorNSTextView, coordinator: Coordinator) {
        textView.onSaveShortcut = { [weak coordinator] in coordinator?.parent.onSaveShortcut() }
        textView.onEscape = { [weak coordinator] in coordinator?.parent.onEscape() }
        textView.onUndoShortcut = { [weak coordinator] in coordinator?.parent.onUndo() }
        textView.onRedoShortcut = { [weak coordinator] in coordinator?.parent.onRedo() }
        textView.onToggleFormatShortcut = { [weak coordinator, weak textView] toggle in
            guard let coordinator, let textView else { return }
            coordinator.applyToggle(toggle, in: textView)
        }
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: RichBubbleTextView
        weak var textView: BubbleEditorNSTextView?
        var lastSyncedVersion: Int = 0
        var lastHandledToggleId: Int = 0
        var lastThemeSignature: String = ""
        var isApplyingProgrammaticUpdate = false
        var didAutoFocus = false

        init(parent: RichBubbleTextView) {
            self.parent = parent
        }

        @MainActor
        func applyToggle(_ toggle: RichTextFormatToggle, in textView: NSTextView) {
            isApplyingProgrammaticUpdate = true
            let mutated = RichTextAttributedAdapter.toggleFormatting(
                toggle,
                in: textView,
                baseFont: parent.baseFont
            )
            isApplyingProgrammaticUpdate = false
            publishFormattingState(for: textView)
            if mutated, let storage = textView.textStorage {
                let doc = RichTextAttributedAdapter.fromAttributedString(
                    storage,
                    defaultTextColor: parent.defaultTextColor
                )
                parent.onDocumentEdited(doc, true)
            }
        }

        @MainActor
        func publishFormattingState(for textView: NSTextView) {
            let state = RichTextAttributedAdapter.activeFormattingState(for: textView)
            parent.onFormattingStateChanged(state)
        }

        func textDidChange(_ notification: Notification) {
            guard !isApplyingProgrammaticUpdate,
                  let textView = notification.object as? NSTextView,
                  let storage = textView.textStorage
            else {
                return
            }
            if textView.hasMarkedText() {
                return
            }
            let doc = RichTextAttributedAdapter.fromAttributedString(
                storage,
                defaultTextColor: parent.defaultTextColor
            )
            parent.onDocumentEdited(doc, false)
            Task { @MainActor in
                self.publishFormattingState(for: textView)
            }
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            guard let textView = notification.object as? NSTextView else { return }
            Task { @MainActor in
                self.publishFormattingState(for: textView)
            }
        }
    }
}
