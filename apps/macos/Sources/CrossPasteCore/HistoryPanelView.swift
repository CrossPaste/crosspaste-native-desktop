import CrossPasteFFI
import SwiftUI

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

    @State private var isAddingTag: Bool = false
    @State private var newTagName: String = ""
    @State private var renamingTag: PasteTagViewModel?
    @State private var renameTagText: String = ""

    @State private var tagDragState = TagDragReorderState<PasteTagViewModel>(initial: [])
    @State private var tagFramesById: [Int64: CGRect] = [:]
    @State private var dragStartTranslationX: CGFloat = 0

    @State private var visibleCardIndices: Set<Int> = []
    @State private var stripWidth: CGFloat = 1200
    @State private var isToStartHovered: Bool = false
    @State private var searchFieldFrame: CGRect = .zero

    public init(
        store: HistoryStore,
        focusToken: Int,
        previousAppName: String? = nil,
        isAccessibilityTrusted: Bool,
        onSelectPaste: @escaping (Int64, PasteWriteMode) -> Void,
        onClose: @escaping () -> Void,
        onOpenAccessibilitySettings: @escaping () -> Void,
        onOpenSettings: @escaping () -> Void = {}
    ) {
        self.store = store
        self.focusToken = focusToken
        self.previousAppName = previousAppName
        self.isAccessibilityTrusted = isAccessibilityTrusted
        self.onSelectPaste = onSelectPaste
        self.onClose = onClose
        self.onOpenAccessibilitySettings = onOpenAccessibilitySettings
        self.onOpenSettings = onOpenSettings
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

            if store.isTypeMenuOpen {
                Color.clear
                    .contentShape(Rectangle())
                    .onTapGesture {
                        store.closeTypeMenu()
                    }
                    .zIndex(15)

                typeFilterPopup
                    .offset(
                        x: max(16, searchFieldFrame.maxX - 168),
                        y: searchFieldFrame.minY + 48
                    )
                    .zIndex(20)
            }
        }
        .coordinateSpace(name: "SearchWindowSpace")
        .onPreferenceChange(SearchFieldFramePreferenceKey.self) { frame in
            searchFieldFrame = frame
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
        .onChange(of: store.requestCreateTagToken) { _, _ in
            newTagName = ""
            isAddingTag = true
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
        .popover(
            isPresented: Binding(
                get: { renamingTag != nil },
                set: { presented in
                    if !presented {
                        renamingTag = nil
                    }
                }
            )
        ) {
            renameTagPopover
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
                Text("Paste to \(appName)")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                quickPasteView
            }

            Spacer(minLength: 4)

            if case let .unavailable(reason) = store.syncStatus {
                Label("Sync offline", systemImage: "exclamationmark.triangle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(.orange)
                    .help("Sync unavailable: \(reason)")
            }

            if !isAccessibilityTrusted {
                Button("Grant Accessibility") {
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
            quickPasteKeycap("Double-click") {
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
                placeholder: "Search clipboard…",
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
            if store.isTypeMenuOpen {
                store.closeTypeMenu()
            } else {
                store.openTypeMenu()
            }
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

    /// Non-focusable popup matching Kotlin `SearchTrailingIcon.kt` (y-offset 48, radius 6, shadow 14, 32pt row).
    private var typeFilterPopup: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(Array(SearchWindowMetrics.filterTypeChoices.enumerated()), id: \.offset) { idx, choice in
                let isSelected = store.selectedKind == choice
                let isHighlighted = store.focusedZone == .typeFilter && store.highlightedTypeIndex == idx

                Button {
                    store.selectKind(choice)
                    store.closeTypeMenu()
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: SearchWindowMetrics.symbolName(for: choice))
                            .font(.system(size: 14, weight: .medium))
                            .foregroundStyle(Color.accentColor)
                            .frame(width: 18)
                        Text(choice.map { SearchWindowMetrics.defaultTypeTitle(for: $0) } ?? "All")
                            .font(.system(size: 13, weight: isSelected ? .semibold : .regular))
                            .foregroundStyle(.primary)
                        Spacer(minLength: 8)
                        if isSelected {
                            Image(systemName: "checkmark")
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(Color.accentColor)
                        }
                    }
                    .padding(.horizontal, 12)
                    .frame(width: 156, height: 32)
                    .background(isSelected ? Color.accentColor.opacity(0.16) : Color.clear)
                    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .keyboardHighlightRing(visible: isHighlighted, outset: 0, cornerRadius: 6)
                }
                .buttonStyle(.plain)
            }
        }
        .padding(6)
        .background(.regularMaterial)
        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.5)
        )
        .shadow(color: .black.opacity(0.22), radius: 14, y: 4)
        .zIndex(20)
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
        let isTagBarFocused = store.focusedZone == .tagBar
        let highlightIndex = min(store.highlightedTagIndex, store.tags.count)
        let highlightedTagId = highlightIndex < store.tags.count ? store.tags[highlightIndex].id : nil
        let highlightedScrollTarget = highlightedTagId.map { "tag-\($0)" } ?? "tag-add"

        return ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(tagDragState.displayList, id: \.id) { tag in
                        tagChip(
                            tag,
                            isHighlighted: isTagBarFocused && tag.id == highlightedTagId
                        )
                        .id("tag-\(tag.id)")
                    }

                    Button {
                        newTagName = ""
                        isAddingTag = true
                    } label: {
                        Image(systemName: "plus")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(Color.accentColor)
                            .frame(width: 32, height: 32)
                            .background(Color.primary.opacity(0.06))
                            .clipShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .keyboardHighlightRing(visible: isTagBarFocused && highlightIndex == store.tags.count)
                    .help("New tag")
                    .id("tag-add")
                    .popover(isPresented: $isAddingTag) {
                        newTagPopover
                    }
                }
                .padding(.horizontal, 4)
                .padding(.vertical, 4)
            }
            .coordinateSpace(name: "TagBarSpace")
            .onPreferenceChange(TagChipFramePreferenceKey.self) { frames in
                tagFramesById = frames
            }
            .onChange(of: store.focusedZone) { _, newZone in
                if newZone == .tagBar {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
                    }
                }
            }
            .onChange(of: store.highlightedTagIndex) { _, _ in
                if store.focusedZone == .tagBar {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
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
                .font(.system(size: 12, weight: isSelected ? .semibold : .regular))
                .foregroundStyle(isSelected ? Color.accentColor : Color.primary)
                .lineLimit(1)
        }
        .padding(.horizontal, 10)
        .frame(height: 28)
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
            renameTagText = tag.name
            renamingTag = tag
        }
        .onTapGesture(count: 1) {
            store.toggleTagFilter(tag.id)
        }
        .highPriorityGesture(reorderGesture)
        .contextMenu {
            Button("Rename Tag…") {
                renameTagText = tag.name
                renamingTag = tag
            }
            Button("Delete Tag", role: .destructive) {
                store.deleteTag(tagId: tag.id)
            }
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
                Text("Cancel Cut")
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

    private var newTagPopover: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("New Tag")
                .font(.system(size: 13, weight: .semibold))
            TextField("Tag name", text: $newTagName)
                .textFieldStyle(.roundedBorder)
                .frame(width: 180)
                .onSubmit {
                    submitNewTag()
                }
            HStack {
                Spacer()
                Button("Cancel") {
                    isAddingTag = false
                }
                Button("Create") {
                    submitNewTag()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(newTagName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(12)
    }

    private var renameTagPopover: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Rename Tag")
                .font(.system(size: 13, weight: .semibold))
            TextField("Tag name", text: $renameTagText)
                .textFieldStyle(.roundedBorder)
                .frame(width: 180)
                .onSubmit {
                    submitRenameTag()
                }
            HStack {
                Spacer()
                Button("Cancel") {
                    renamingTag = nil
                }
                Button("Save") {
                    submitRenameTag()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(renameTagText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(12)
    }

    private func submitNewTag() {
        let name = newTagName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        let color = SearchWindowMetrics.defaultTagColors[store.tags.count % SearchWindowMetrics.defaultTagColors.count]
        store.createTag(name: name, color: color)
        isAddingTag = false
        newTagName = ""
    }

    private func submitRenameTag() {
        let trimmed = renameTagText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let tag = renamingTag, !trimmed.isEmpty else { return }
        store.renameTag(tagId: tag.id, name: trimmed)
        renamingTag = nil
        renameTagText = ""
    }

    // MARK: - Horizontal Card Strip (matching SidePasteboardContentView.kt + ToStartView.kt)

    private func shouldShowToStart(metrics: SearchWindowMetrics) -> Bool {
        guard let firstVisible = visibleCardIndices.min() else { return false }
        let slotWidth = max(1, metrics.cardSize + SearchWindowMetrics.padding)
        let visibleCount = max(1, Int(stripWidth / slotWidth))
        return firstVisible >= visibleCount * 3
    }

    private func horizontalCardStrip(metrics: SearchWindowMetrics) -> some View {
        ZStack(alignment: .bottomTrailing) {
            GeometryReader { geo in
                Group {
                    if store.items.isEmpty {
                        emptyState
                    } else {
                        ScrollViewReader { proxy in
                            ScrollView(.horizontal, showsIndicators: true) {
                                LazyHStack(spacing: SearchWindowMetrics.padding) {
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
                                            onSelect: {
                                                store.select(pasteId: card.id)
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
                                    }
                                }
                                .padding(.horizontal, SearchWindowMetrics.padding)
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

            if shouldShowToStart(metrics: metrics) {
                toStartButton
                    .padding(.trailing, 32)
                    .padding(.bottom, 16)
                    .transition(.opacity)
            }
        }
        .padding(.bottom, SearchWindowMetrics.padding)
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
        case .moveUp, .moveLeft:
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
