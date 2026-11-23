import AppKit
import CrossPasteFFI
import SwiftUI

/// Single-line AppKit text field for inline tag creation and renaming, matching Kotlin
/// `EditableTagChip` (`BasicTextField`) with auto-focus, select-all, IME safety, Enter/focus-loss
/// submit, and Escape cancellation.
private struct InlineTagTextField: NSViewRepresentable {
    @Binding var text: String
    let onSubmit: (String) -> Void
    let onCancel: () -> Void

    @Environment(\.crossPasteFontFamily) private var fontFamily

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField()
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: 12, weight: .semibold)
        field.textColor = .labelColor
        field.usesSingleLineMode = true
        field.lineBreakMode = .byClipping
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.delegate = context.coordinator
        field.stringValue = text
        return field
    }

    func updateNSView(_ nsView: NSTextField, context: Context) {
        context.coordinator.parent = self
        let desiredFont = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: 12, weight: .semibold)
        if nsView.font != desiredFont {
            nsView.font = desiredFont
        }
        let isComposing = (nsView.currentEditor() as? NSTextView)?.hasMarkedText() ?? false
        if !isComposing && nsView.stringValue != text {
            nsView.stringValue = text
        }
        if !context.coordinator.didAutoFocus {
            context.coordinator.didAutoFocus = true
            DispatchQueue.main.async {
                guard let window = nsView.window else { return }
                window.makeFirstResponder(nsView)
                if let editor = nsView.currentEditor() {
                    editor.selectAll(nil)
                }
            }
        }
    }

    final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: InlineTagTextField
        var didAutoFocus = false
        private var finished = false

        init(parent: InlineTagTextField) {
            self.parent = parent
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else { return }
            parent.text = field.stringValue
        }

        func controlTextDidEndEditing(_ obj: Notification) {
            guard !finished else { return }
            finished = true
            let finalText = (obj.object as? NSTextField)?.stringValue ?? parent.text
            parent.text = finalText
            if finalText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                parent.onCancel()
            } else {
                parent.onSubmit(finalText)
            }
        }

        func control(
            _ control: NSControl,
            textView: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
            if textView.hasMarkedText() {
                return false
            }
            if commandSelector == #selector(NSResponder.insertNewline(_:))
                || commandSelector == #selector(NSResponder.insertLineBreak(_:))
            {
                guard !finished else { return true }
                finished = true
                let finalText = textView.string
                parent.text = finalText
                parent.onSubmit(finalText)
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                guard !finished else { return true }
                finished = true
                parent.onCancel()
                return true
            }
            return false
        }
    }
}

/// Inline editable pill chip matching Kotlin `EditableTagChip.kt` interaction while preserving the
/// macOS translucent pill material and unified tag chip height.
private struct EditableTagChipView: View {
    let color: Int64
    let onSubmit: (String) -> Void
    let onCancel: () -> Void

    @State private var text: String

    init(
        initialName: String,
        color: Int64,
        onSubmit: @escaping (String) -> Void,
        onCancel: @escaping () -> Void
    ) {
        self.color = color
        self.onSubmit = onSubmit
        self.onCancel = onCancel
        self._text = State(initialValue: initialName)
    }

    var body: some View {
        let dotColor = ColorFormatting.swiftUIColor(fromArgb: Int32(truncatingIfNeeded: color))

        HStack(spacing: 6) {
            Circle()
                .fill(dotColor)
                .frame(width: 8, height: 8)

            ZStack(alignment: .leading) {
                Text(text.isEmpty ? " " : text)
                    .font(.system(size: 12, weight: .semibold))
                    .lineLimit(1)
                    .padding(.trailing, 6)
                    .opacity(0)
                    .accessibilityHidden(true)

                InlineTagTextField(
                    text: $text,
                    onSubmit: onSubmit,
                    onCancel: onCancel
                )
            }
            .frame(minWidth: 24, maxWidth: 160, alignment: .leading)
            .frame(height: 18)

            Button {
                onSubmit(text)
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 16, height: 16)
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .help("Done")
        }
        .padding(.leading, 10)
        .padding(.trailing, 8)
        .frame(height: SearchWindowMetrics.tagChipHeight)
        .background(Color.accentColor.opacity(0.12))
        .clipShape(Capsule())
        .overlay(
            Capsule()
                .strokeBorder(Color.accentColor.opacity(0.75), lineWidth: 1.5)
        )
    }
}

/// Native macOS context menu overlay for tag chips that only intercepts right-click / Ctrl+click,
/// matching Kotlin `DesktopPasteTagMenuService` (Rename, horizontal 8-swatch color palette,
/// separator, Delete) while leaving left-click, double-click, and long-press drag untouched.
private struct TagContextMenuOverlay: NSViewRepresentable {
    let selectedColor: Int64
    let renameTitle: String
    let deleteTitle: String
    let onRename: () -> Void
    let onSelectColor: (Int64) -> Void
    let onDelete: () -> Void

    func makeNSView(context: Context) -> TagContextMenuNSView {
        let view = TagContextMenuNSView()
        update(view)
        return view
    }

    func updateNSView(_ nsView: TagContextMenuNSView, context: Context) {
        update(nsView)
    }

    private func update(_ view: TagContextMenuNSView) {
        view.selectedColor = selectedColor
        view.renameTitle = renameTitle
        view.deleteTitle = deleteTitle
        view.onRename = onRename
        view.onSelectColor = onSelectColor
        view.onDelete = onDelete
    }
}

private final class TagContextMenuTarget: NSObject {
    let onRename: () -> Void
    let onSelectColor: (Int64) -> Void
    let onDelete: () -> Void

    init(
        onRename: @escaping () -> Void,
        onSelectColor: @escaping (Int64) -> Void,
        onDelete: @escaping () -> Void
    ) {
        self.onRename = onRename
        self.onSelectColor = onSelectColor
        self.onDelete = onDelete
    }

    @objc func handleRename(_ sender: Any?) {
        onRename()
    }

    @objc func handleDelete(_ sender: Any?) {
        onDelete()
    }
}

private final class TagColorSwatchButton: NSControl {
    let colorValue: Int64
    let isSwatchSelected: Bool
    private let onSelect: (Int64) -> Void
    private var isHovered = false
    private var trackingAreaRef: NSTrackingArea?

    init(colorValue: Int64, isSelected: Bool, onSelect: @escaping (Int64) -> Void) {
        self.colorValue = colorValue
        self.isSwatchSelected = isSelected
        self.onSelect = onSelect
        super.init(frame: NSRect(x: 0, y: 0, width: 22, height: 22))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = trackingAreaRef {
            removeTrackingArea(existing)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeAlways],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingAreaRef = area
    }

    override func mouseEntered(with event: NSEvent) {
        isHovered = true
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        isHovered = false
        needsDisplay = true
    }

    override func mouseDown(with event: NSEvent) {
        onSelect(colorValue)
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        let components = ColorFormatting.components(fromArgb: Int32(truncatingIfNeeded: colorValue))
        let fillColor = NSColor(
            srgbRed: components.red,
            green: components.green,
            blue: components.blue,
            alpha: components.alpha
        )

        if isSwatchSelected || isHovered {
            let ringRect = bounds.insetBy(dx: 1, dy: 1)
            let ringPath = NSBezierPath(ovalIn: ringRect)
            ringPath.lineWidth = isSwatchSelected ? 1.8 : 1.2
            let ringColor = isSwatchSelected
                ? NSColor.labelColor
                : NSColor.labelColor.withAlphaComponent(0.45)
            ringColor.setStroke()
            ringPath.stroke()
        }

        let dotRect = bounds.insetBy(dx: 3, dy: 3)
        let dotPath = NSBezierPath(ovalIn: dotRect)
        fillColor.setFill()
        dotPath.fill()
    }
}

private final class TagContextMenuNSView: NSView {
    var selectedColor: Int64 = 0
    var renameTitle: String = "Rename"
    var deleteTitle: String = "Delete"
    var onRename: () -> Void = {}
    var onSelectColor: (Int64) -> Void = { _ in }
    var onDelete: () -> Void = {}

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let event = NSApp.currentEvent else { return nil }
        let isContextClick = event.type == .rightMouseDown
            || event.type == .rightMouseUp
            || (event.type == .leftMouseDown && event.modifierFlags.contains(.control))
        return isContextClick ? super.hitTest(point) : nil
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let menu = NSMenu()
        let target = TagContextMenuTarget(
            onRename: onRename,
            onSelectColor: onSelectColor,
            onDelete: onDelete
        )

        let renameItem = NSMenuItem(
            title: renameTitle,
            action: #selector(TagContextMenuTarget.handleRename(_:)),
            keyEquivalent: ""
        )
        renameItem.target = target
        renameItem.representedObject = target
        menu.addItem(renameItem)

        let paletteItem = NSMenuItem()
        paletteItem.view = makeColorPaletteView(menu: menu, target: target)
        menu.addItem(paletteItem)

        menu.addItem(.separator())

        let deleteItem = NSMenuItem(
            title: deleteTitle,
            action: #selector(TagContextMenuTarget.handleDelete(_:)),
            keyEquivalent: ""
        )
        deleteItem.target = target
        deleteItem.representedObject = target
        menu.addItem(deleteItem)

        return menu
    }

    private func makeColorPaletteView(menu: NSMenu, target: TagContextMenuTarget) -> NSView {
        let colors = SearchWindowMetrics.defaultTagColors
        let swatchSize: CGFloat = 22
        let spacing: CGFloat = 8
        let horizontalPadding: CGFloat = 14
        let verticalPadding: CGFloat = 6

        let width = horizontalPadding * 2
            + CGFloat(colors.count) * swatchSize
            + CGFloat(max(0, colors.count - 1)) * spacing
        let height = swatchSize + verticalPadding * 2
        let container = NSView(frame: NSRect(x: 0, y: 0, width: width, height: height))

        for (index, colorVal) in colors.enumerated() {
            let x = horizontalPadding + CGFloat(index) * (swatchSize + spacing)
            let swatch = TagColorSwatchButton(
                colorValue: colorVal,
                isSelected: colorVal == selectedColor
            ) { [weak menu] chosen in
                target.onSelectColor(chosen)
                menu?.cancelTracking()
            }
            swatch.frame = NSRect(x: x, y: verticalPadding, width: swatchSize, height: swatchSize)
            container.addSubview(swatch)
        }

        return container
    }
}

private struct TagChipFramePreferenceKey: PreferenceKey {
    static var defaultValue: [Int64: CGRect] = [:]
    static func reduce(value: inout [Int64: CGRect], nextValue: () -> [Int64: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, new in new })
    }
}

private struct SearchFieldFramePreferenceKey: PreferenceKey {
    static var defaultValue: CGRect = .zero
    static func reduce(value: inout CGRect, nextValue: () -> CGRect) {
        let next = nextValue()
        if next != .zero {
            value = next
        }
    }
}

/// 1:1 native SwiftUI port of Kotlin `SideSearchWindowContent` + `SideSearchInputView` +
/// `QuickPasteView` + `SearchTrailingIcon` + `SearchTagsView` + `SidePasteboardContentView` +
/// `ToStartView`.
public struct HistoryPanelView: View {
    @ObservedObject public var store: HistoryStore
    public let focusToken: Int
    public let previousAppName: String?
    public let isAccessibilityTrusted: Bool
    public let onSelectPaste: (Int64, PasteWriteMode) -> Void
    public let onClose: () -> Void
    public let onOpenAccessibilitySettings: () -> Void
    public let onOpenSettings: () -> Void
    public let onOpenTypeMenu: (CGRect) -> Void
    public let onSearchFieldFrameChange: (CGRect) -> Void

    @State private var tagDragState = TagDragReorderState<PasteTagViewModel>(initial: [])
    @State private var tagFramesById: [Int64: CGRect] = [:]
    @State private var dragStartTranslationX: CGFloat = 0

    @State private var visibleCardIndices: Set<Int> = []
    @ObservedObject private var localeStore: LocaleStore
    @State private var stripWidth: CGFloat = 1200
    @State private var isToStartHovered: Bool = false
    @State private var searchFieldFrame: CGRect = .zero
    @StateObject private var cardStripScrollController = HorizontalScrollController()

    public init(
        store: HistoryStore,
        focusToken: Int,
        previousAppName: String? = nil,
        isAccessibilityTrusted: Bool,
        onSelectPaste: @escaping (Int64, PasteWriteMode) -> Void,
        onClose: @escaping () -> Void,
        onOpenAccessibilitySettings: @escaping () -> Void,
        onOpenSettings: @escaping () -> Void = {},
        onOpenTypeMenu: @escaping (CGRect) -> Void = { _ in },
        onSearchFieldFrameChange: @escaping (CGRect) -> Void = { _ in }
    ) {
        self.store = store
        self._localeStore = ObservedObject(wrappedValue: store.localeStore)
        self.focusToken = focusToken
        self.previousAppName = previousAppName
        self.isAccessibilityTrusted = isAccessibilityTrusted
        self.onSelectPaste = onSelectPaste
        self.onClose = onClose
        self.onOpenAccessibilitySettings = onOpenAccessibilitySettings
        self.onOpenSettings = onOpenSettings
        self.onOpenTypeMenu = onOpenTypeMenu
        self.onSearchFieldFrameChange = onSearchFieldFrameChange
    }

    public var body: some View {
        let metrics = SearchWindowMetrics(searchWindowHeight: store.searchWindowHeight)

        ZStack(alignment: .topLeading) {
            VStack(spacing: 0) {
                topBar
                horizontalCardStrip(metrics: metrics)
            }
            .frame(maxWidth: .infinity, minHeight: metrics.windowHeight, maxHeight: metrics.windowHeight)
            .background(.ultraThinMaterial)
            .overlay(alignment: .top) {
                Divider()
            }
        }
        .coordinateSpace(name: "SearchWindowSpace")
        .environment(\.crossPasteFontFamily, store.uiFontFamily)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .onPreferenceChange(SearchFieldFramePreferenceKey.self) { frame in
            searchFieldFrame = frame
            onSearchFieldFrameChange(frame)
        }
        .overlay(alignment: .topTrailing) {
            if let banner = store.bannerMessage, !banner.isEmpty {
                toastBanner(banner)
                    .padding(.top, 8)
                    .padding(.trailing, 32)
            }
        }
        .onAppear {
            tagDragState.syncFromSource(store.tags)
        }
        .onChange(of: store.tags) { _, newTags in
            tagDragState.syncFromSource(newTags)
        }
        .onChange(of: focusToken) { _, _ in
            cardStripScrollController.resetVisibility()
        }
        .onChange(of: store.items.isEmpty) { _, isEmpty in
            if isEmpty {
                cardStripScrollController.resetVisibility()
            }
        }
        .sheet(
            isPresented: Binding(
                get: { store.activeDetail != nil },
                set: { presented in
                    if !presented {
                        store.closeDetail()
                    }
                }
            )
        ) {
            if let detail = store.activeDetail {
                PasteDetailSheetView(
                    detail: detail,
                    tags: store.tags,
                    relativeTime: store.relativeTimeLabel(for: detail.id),
                    localeStore: localeStore,
                    onCopy: {
                        store.copyPaste(pasteId: detail.id)
                    },
                    onPaste: { mode in
                        store.closeDetail()
                        onSelectPaste(detail.id, mode)
                    },
                    onToggleTag: { tagId in
                        store.togglePasteTag(pasteId: detail.id, tagId: tagId)
                    },
                    onDelete: {
                        store.deletePaste(pasteId: detail.id)
                    },
                    onClose: {
                        store.closeDetail()
                    }
                )
            }
        }
    }

    // MARK: - Top Bar (64 pt, matching SideSearchInputView.kt)

    private var topBar: some View {
        HStack(spacing: 14) {
            leftRegion
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.leading, 32)

            centerSearchField
                .frame(minWidth: 360, idealWidth: 600, maxWidth: 800)

            rightRegion
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.trailing, 32)
        }
        .frame(maxWidth: .infinity)
        .frame(height: SearchWindowMetrics.topBarHeight)
        .zIndex(10)
    }

    private var leftRegion: some View {
        HStack(spacing: 8) {
            if let appName = previousAppName, !appName.isEmpty {
                Text("\(localeStore.t("paste_to")) \(appName)")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                quickPasteView
            }

            Spacer(minLength: 4)

            if case let .unavailable(reason) = store.syncStatus {
                Label(localeStore.t("sync_status_disconnected"), systemImage: "exclamationmark.triangle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(.orange)
                    .help("Sync unavailable: \(reason)")
            }

            if !isAccessibilityTrusted {
                Button(localeStore.t("accessibility_permission_btn")) {
                    onOpenAccessibilitySettings()
                }
                .buttonStyle(.link)
                .font(.system(size: 11))
            }
        }
    }

    /// 1:1 port of Kotlin `QuickPasteView.kt` + `KeyboardView.kt`: clickable keycaps `↵` / `Double-click`.
    private var quickPasteView: some View {
        HStack(spacing: 8) {
            quickPasteKeycap("↵") {
                if let selected = store.selectedCard {
                    onSelectPaste(selected.id, .default)
                }
            }
            Text("/")
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
            quickPasteKeycap(localeStore.t("double_click")) {
                if let selected = store.selectedCard {
                    onSelectPaste(selected.id, .default)
                }
            }
        }
        .fixedSize()
    }

    private func quickPasteKeycap(_ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(label)
                .font(.system(size: 11, weight: .bold, design: .monospaced))
                .foregroundStyle(.primary)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(Color.primary.opacity(0.08))
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(Color.primary.opacity(0.18), lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .help("Paste selected item")
    }

    private var centerSearchField: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(Color.accentColor)

            IMESearchField(
                text: Binding(
                    get: { store.searchText },
                    set: { store.updateSearchText($0) }
                ),
                placeholder: localeStore.t("search_clipboard"),
                focusToken: focusToken,
                isFocused: store.focusedZone == .searchInput,
                onFocusChanged: { focused in
                    if focused && store.focusedZone != .searchInput {
                        store.focusZone(.searchInput)
                    }
                },
                onCaretAtEndChanged: { atEnd in
                    store.isSearchCaretAtEnd = atEnd
                },
                onCommand: handleKeyCommand
            )
            .frame(height: 24)

            if !store.searchText.isEmpty {
                Button {
                    store.clearSearch()
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .help("Clear search")
            }

            typeFilterTrigger
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .background(Color.primary.opacity(0.07))
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        .background(
            GeometryReader { geo in
                Color.clear.preference(
                    key: SearchFieldFramePreferenceKey.self,
                    value: geo.frame(in: .named("SearchWindowSpace"))
                )
            }
        )
    }

    private var typeFilterTrigger: some View {
        Button {
            onOpenTypeMenu(searchFieldFrame)
        } label: {
            Image(systemName: SearchWindowMetrics.symbolName(for: store.selectedKind))
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(Color.accentColor)
                .frame(width: 26, height: 26)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .keyboardHighlightRing(
            visible: store.focusedZone == .typeFilter && !store.isTypeMenuOpen,
            outset: 0,
            cornerRadius: 6
        )
        .help(store.selectedKind.map { "Filter: \(SearchWindowMetrics.defaultTypeTitle(for: $0))" } ?? "Filter by type")
    }

    // MARK: - Right Region: Tag Bar + Cancel Cut Pill + Settings Button

    private var rightRegion: some View {
        HStack(spacing: 14) {
            tagBarScrollView
                .frame(maxWidth: .infinity, alignment: .leading)

            if store.pendingCutPasteId != nil {
                cancelCutPill
            }

            settingsButton
        }
    }

    private var tagBarScrollView: some View {
        let isTagBarFocused = store.focusedZone == .tagBar && !store.isEditingTag
        let highlightIndex = min(store.highlightedTagIndex, store.tags.count)
        let highlightedTagId = highlightIndex < store.tags.count ? store.tags[highlightIndex].id : nil
        let highlightedScrollTarget = highlightedTagId.map { "tag-\($0)" } ?? "tag-add"

        return ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(tagDragState.displayList, id: \.id) { tag in
                        Group {
                            if store.editingTagId == tag.id {
                                EditableTagChipView(
                                    initialName: tag.name,
                                    color: tag.color,
                                    onSubmit: { submitted in
                                        store.commitTagRename(tagId: tag.id, name: submitted)
                                    },
                                    onCancel: {
                                        store.cancelTagEditing(restorePasteListFocus: true)
                                    }
                                )
                            } else {
                                tagChip(
                                    tag,
                                    isHighlighted: isTagBarFocused && tag.id == highlightedTagId
                                )
                            }
                        }
                        .id("tag-\(tag.id)")
                    }

                    if let draft = store.draftNewTag {
                        EditableTagChipView(
                            initialName: draft.name,
                            color: draft.color,
                            onSubmit: { submitted in
                                store.commitNewTag(name: submitted)
                            },
                            onCancel: {
                                store.cancelTagEditing(restorePasteListFocus: true)
                            }
                        )
                        .id("tag-new-\(draft.sortOrder)")
                    }

                    Button {
                        store.startCreatingTag()
                    } label: {
                        Image(systemName: "plus")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(Color.accentColor)
                            .padding(.horizontal, 12)
                            .frame(minWidth: SearchWindowMetrics.tagAddChipMinWidth)
                            .frame(height: SearchWindowMetrics.tagChipHeight)
                            .background(Color.primary.opacity(0.06))
                            .clipShape(Capsule())
                    }
                    .buttonStyle(.plain)
                    .keyboardHighlightRing(visible: isTagBarFocused && highlightIndex == store.tags.count)
                    .help("New tag")
                    .id("tag-add")
                }
                .padding(.horizontal, 4)
                .padding(.vertical, 4)
            }
            .coordinateSpace(name: "TagBarSpace")
            .onPreferenceChange(TagChipFramePreferenceKey.self) { frames in
                tagFramesById = frames
            }
            .onChange(of: store.focusedZone) { _, newZone in
                if newZone == .tagBar && !store.isEditingTag {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
                    }
                }
            }
            .onChange(of: store.highlightedTagIndex) { _, _ in
                if store.focusedZone == .tagBar && !store.isEditingTag {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
                    }
                }
            }
            .onChange(of: store.draftNewTag) { _, newDraft in
                if let newDraft {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo("tag-new-\(newDraft.sortOrder)", anchor: .trailing)
                    }
                }
            }
            .onChange(of: store.editingTagId) { _, newId in
                if let newId {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo("tag-\(newId)")
                    }
                }
            }
        }
    }

    private func tagChip(_ tag: PasteTagViewModel, isHighlighted: Bool) -> some View {
        let isSelected = store.selectedTagId == tag.id
        let isDragging = tagDragState.isDragging(tag.id)
        let dotColor = ColorFormatting.swiftUIColor(fromArgb: Int32(truncatingIfNeeded: tag.color))

        let reorderGesture = LongPressGesture(minimumDuration: 0.2)
            .sequenced(before: DragGesture(minimumDistance: 0, coordinateSpace: .named("TagBarSpace")))
            .onChanged { value in
                switch value {
                case .first(true):
                    break
                case let .second(true, drag):
                    if !tagDragState.isDragging(tag.id) {
                        dragStartTranslationX = drag?.translation.width ?? 0
                        tagDragState.startDrag(tagId: tag.id, initialDriftX: 0)
                    } else if let drag {
                        let deltaX = drag.translation.width - dragStartTranslationX
                        dragStartTranslationX = drag.translation.width
                        tagDragState.handleDragMove(deltaX: deltaX, framesById: tagFramesById)
                    }
                default:
                    break
                }
            }
            .onEnded { _ in
                if tagDragState.isDragging(tag.id) {
                    if let newOrder = tagDragState.finalizeDrag(persisted: store.tags) {
                        store.reorderTags(orderedIds: newOrder)
                    }
                }
                dragStartTranslationX = 0
            }

        return HStack(spacing: 6) {
            Circle()
                .fill(dotColor)
                .frame(width: 8, height: 8)
            Text(tag.name)
                .crossPasteFont(size: 12, weight: isSelected ? .semibold : .regular)
                .foregroundStyle(isSelected ? Color.accentColor : Color.primary)
                .lineLimit(1)
        }
        .padding(.horizontal, 10)
        .frame(height: SearchWindowMetrics.tagChipHeight)
        .background(
            isDragging
                ? Color(nsColor: .controlBackgroundColor)
                : (isSelected ? Color.accentColor.opacity(0.18) : Color.primary.opacity(0.06))
        )
        .clipShape(Capsule())
        .keyboardHighlightRing(visible: isHighlighted)
        .scaleEffect(isDragging ? 1.05 : 1.0)
        .shadow(color: .black.opacity(isDragging ? 0.22 : 0), radius: isDragging ? 4 : 0, y: 2)
        .offset(x: isDragging ? tagDragState.dragOffsetX : 0)
        .zIndex(isDragging ? 10 : 0)
        .background(
            GeometryReader { geo in
                Color.clear.preference(
                    key: TagChipFramePreferenceKey.self,
                    value: [tag.id: geo.frame(in: .named("TagBarSpace"))]
                )
            }
        )
        .contentShape(Capsule())
        .onTapGesture(count: 2) {
            store.startEditingTag(tag.id)
        }
        .onTapGesture(count: 1) {
            store.toggleTagFilter(tag.id)
            store.focusZone(.pasteList)
        }
        .highPriorityGesture(reorderGesture)
        .overlay {
            TagContextMenuOverlay(
                selectedColor: tag.color,
                renameTitle: localeStore.t("rename"),
                deleteTitle: localeStore.t("delete"),
                onRename: {
                    store.startEditingTag(tag.id)
                },
                onSelectColor: { color in
                    store.updateTagColor(tagId: tag.id, color: color)
                },
                onDelete: {
                    store.deleteTag(tagId: tag.id)
                }
            )
        }
    }

    /// 1:1 port of Kotlin `SideSearchInputView.kt` Cancel Cut pill (`height = 20`, radius `4`).
    private var cancelCutPill: some View {
        Button {
            store.cancelCut()
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "arrow.uturn.backward")
                    .font(.system(size: 11, weight: .semibold))
                Text(localeStore.t("cancel_cut"))
                    .font(.system(size: 11, weight: .medium))
            }
            .foregroundStyle(.white)
            .padding(.horizontal, 8)
            .frame(height: 20)
            .background(Color.accentColor)
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
        }
        .buttonStyle(.plain)
        .help("Restore cut clipboard item")
    }

    private var settingsButton: some View {
        Button {
            onOpenSettings()
        } label: {
            Image(systemName: "gearshape")
                .font(.system(size: 16, weight: .medium))
                .foregroundStyle(Color.accentColor)
                .frame(width: 28, height: 28)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .keyboardHighlightRing(
            visible: store.focusedZone == .settings,
            outset: 0,
            cornerRadius: 6
        )
        .help("Settings")
    }

    // MARK: - Horizontal Card Strip (matching SidePasteboardContentView.kt + ToStartView.kt)

    private func shouldShowToStart(metrics: SearchWindowMetrics) -> Bool {
        guard let firstVisible = visibleCardIndices.min() else { return false }
        let slotWidth = max(1, metrics.cardSize + SearchWindowMetrics.padding)
        let visibleCount = max(1, Int(stripWidth / slotWidth))
        return firstVisible >= visibleCount * 3
    }

    private func horizontalCardStrip(metrics: SearchWindowMetrics) -> some View {
        ZStack(alignment: .bottom) {
            GeometryReader { geo in
                Group {
                    if store.items.isEmpty {
                        emptyState
                            .padding(.bottom, SearchWindowMetrics.padding)
                    } else {
                        ScrollViewReader { proxy in
                            ScrollView(.horizontal, showsIndicators: false) {
                                LazyHStack(alignment: .top, spacing: 0) {
                                    ForEach(Array(store.items.enumerated()), id: \.element.id) { index, card in
                                        PasteCardRowView(
                                            card: card,
                                            index: index,
                                            metrics: metrics,
                                            isSelected: card.id == store.selectedPasteId,
                                            showTop9: store.showTop9Badges,
                                            relativeTime: store.relativeTimeLabel(for: card.id),
                                            tags: store.tags,
                                            pasteTagsState: store.pasteTagsState(for: card.id),
                                            connectedDevices: store.connectedDevices,
                                            isEditingTitle: store.editingCardTitlePasteId == card.id,
                                            localeStore: localeStore,
                                            onSelect: {
                                                store.select(pasteId: card.id)
                                                store.focusZone(.pasteList)
                                            },
                                            onDoubleTap: {
                                                onSelectPaste(card.id, .default)
                                            },
                                            onCopy: {
                                                store.copyPaste(pasteId: card.id)
                                            },
                                            onCut: {
                                                store.cutPaste(pasteId: card.id)
                                            },
                                            onPaste: { mode in
                                                onSelectPaste(card.id, mode)
                                            },
                                            onOpen: {
                                                store.openPasteItem(card)
                                            },
                                            onOpenDetail: {
                                                store.openDetail(pasteId: card.id)
                                            },
                                            onBeginTitleEdit: {
                                                store.editingCardTitlePasteId = card.id
                                            },
                                            onEndTitleEdit: {
                                                if store.editingCardTitlePasteId == card.id {
                                                    store.editingCardTitlePasteId = nil
                                                }
                                            },
                                            onCommitTitle: { newTitle, completion in
                                                store.updatePasteTitle(
                                                    pasteId: card.id,
                                                    title: newTitle,
                                                    completion: completion
                                                )
                                            },
                                            onExtractText: { path in
                                                store.extractTextFromImage(path: path)
                                            },
                                            onToggleTag: { tagId in
                                                store.togglePasteTag(pasteId: card.id, tagId: tagId)
                                            },
                                            onRetryLoadTags: {
                                                store.loadPasteTagsIfNeeded(pasteId: card.id, forceRetry: true)
                                            },
                                            onSyncToDevice: { device in
                                                store.syncPasteToDevice(pasteId: card.id, device: device)
                                            },
                                            onLoadDetailForDragAsync: { completion in
                                                store.loadDetailForDragAsync(pasteId: card.id, completion: completion)
                                            },
                                            onDelete: {
                                                store.deletePaste(pasteId: card.id)
                                            }
                                        )
                                        // Keep the leading (and last-card trailing) spacing inside each
                                        // keyed item container (matching Kotlin SidePasteboardContentView)
                                        // so `proxy.scrollTo(firstId, anchor: .leading)` preserves the left
                                        // padding instead of pinning the first card flush to x = 0.
                                        .padding(.leading, SearchWindowMetrics.padding)
                                        .padding(
                                            .trailing,
                                            index == store.items.count - 1 ? SearchWindowMetrics.padding : 0
                                        )
                                        .id(card.id)
                                        .onAppear {
                                            visibleCardIndices.insert(index)
                                            store.loadPasteTagsIfNeeded(pasteId: card.id)
                                            if index >= max(0, store.items.count - 5) {
                                                store.loadMoreIfNeeded()
                                            }
                                        }
                                        .onDisappear {
                                            visibleCardIndices.remove(index)
                                        }
                                        .onChange(of: store.isSubscribed) { _, isSubscribed in
                                            if isSubscribed {
                                                store.loadPasteTagsIfNeeded(pasteId: card.id)
                                            }
                                        }
                                    }

                                    if store.hasMore {
                                        VStack {
                                            if store.isLoadingMore {
                                                ProgressView()
                                                    .controlSize(.small)
                                            } else {
                                                Button("Load more") {
                                                    store.loadMoreIfNeeded()
                                                }
                                                .buttonStyle(.borderless)
                                            }
                                        }
                                        .frame(width: metrics.cardSize, height: metrics.cardSize)
                                        .padding(.trailing, SearchWindowMetrics.padding)
                                    }
                                }
                                .padding(.bottom, SearchWindowMetrics.padding)
                                .background(HorizontalScrollObserver(controller: cardStripScrollController))
                            }
                            .onChange(of: store.selectedPasteId) { _, newValue in
                                if let id = newValue {
                                    withAnimation(.easeOut(duration: 0.12)) {
                                        proxy.scrollTo(id)
                                    }
                                }
                            }
                            .onChange(of: store.scrollToTopToken) { _, _ in
                                if let firstId = store.items.first?.id {
                                    withAnimation(.easeOut(duration: 0.18)) {
                                        proxy.scrollTo(firstId, anchor: .leading)
                                    }
                                }
                            }
                        }
                    }
                }
                .onAppear {
                    stripWidth = geo.size.width
                }
                .onChange(of: geo.size.width) { _, newWidth in
                    stripWidth = newWidth
                }
            }

            if !store.items.isEmpty {
                HorizontalStripScrollbarView(controller: cardStripScrollController)
            }
        }
        .overlay(alignment: .bottomTrailing) {
            if shouldShowToStart(metrics: metrics) {
                toStartButton
                    .padding(.trailing, 32)
                    .padding(.bottom, 32 + SearchWindowMetrics.padding)
                    .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// 1:1 port of Kotlin `ToStartView.kt`: 36×36 circular button (`alpha 0.5` idle -> `1.0` hover).
    private var toStartButton: some View {
        Button {
            store.scrollToStart()
        } label: {
            Image(systemName: "arrow.left")
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(Color.accentColor.opacity(isToStartHovered ? 1.0 : 0.5))
                .frame(width: 36, height: 36)
                .background(Color(nsColor: .windowBackgroundColor).opacity(isToStartHovered ? 1.0 : 0.5))
                .clipShape(Circle())
                .shadow(color: .black.opacity(0.18), radius: 4, y: 2)
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            isToStartHovered = hovering
        }
        .help("Scroll to start")
    }

    private var emptyState: some View {
        VStack(spacing: 8) {
            Image(systemName: "clipboard")
                .font(.system(size: 28))
                .foregroundStyle(.secondary)
            Text(
                store.searchText.isEmpty && store.selectedKind == nil && store.selectedTagId == nil
                    ? "No clipboard history yet"
                    : "No matching items"
            )
            .font(.system(size: 13, weight: .medium))
            .foregroundStyle(.secondary)
            if !store.searchText.isEmpty || store.selectedKind != nil || store.selectedTagId != nil {
                Button("Clear filters") {
                    store.clearFilters()
                }
                .buttonStyle(.link)
                .font(.system(size: 12))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func toastBanner(_ message: String) -> some View {
        HStack(spacing: 6) {
            Image(systemName: "info.circle.fill")
                .foregroundStyle(Color.accentColor)
                .font(.system(size: 11))
            Text(message)
                .font(.system(size: 11))
                .lineLimit(1)
            Button {
                store.bannerMessage = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 9))
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(.regularMaterial)
        .clipShape(Capsule())
        .shadow(radius: 2)
    }

    private func handleKeyCommand(_ command: IMEKeyCommand) {
        switch command {
        case .moveUp:
            break
        case .moveLeft:
            store.moveSelection(delta: -1)
        case .moveDown:
            store.focusZone(.pasteList)
        case .moveRight:
            if store.isSearchCaretAtEnd {
                store.focusZone(.typeFilter)
            } else {
                store.moveSelection(delta: 1)
            }
        case let .submit(primaryOnly):
            guard let selected = store.selectedCard else { return }
            onSelectPaste(selected.id, primaryOnly ? .primaryOnly : .default)
        case .cancel:
            if store.isTypeMenuOpen {
                store.closeTypeMenu()
            } else if store.activeDetail != nil {
                store.closeDetail()
            } else {
                onClose()
            }
        }
    }
}
