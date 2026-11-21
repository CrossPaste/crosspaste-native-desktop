import CrossPasteFFI
import SwiftUI

/// 1:1 native SwiftUI port of Kotlin `SideSearchWindowContent` + `SideSearchInputView` +
/// `SearchTagsView` + `SidePasteboardContentView`.
public struct HistoryPanelView: View {
    @ObservedObject public var store: HistoryStore
    public let focusToken: Int
    public let previousAppName: String?
    public let isAccessibilityTrusted: Bool
    public let onSelectPaste: (Int64, PasteWriteMode) -> Void
    public let onClose: () -> Void
    public let onOpenAccessibilitySettings: () -> Void

    @State private var isAddingTag: Bool = false
    @State private var newTagName: String = ""
    @State private var renamingTag: PasteTagViewModel?
    @State private var renameTagText: String = ""

    public init(
        store: HistoryStore,
        focusToken: Int,
        previousAppName: String? = nil,
        isAccessibilityTrusted: Bool,
        onSelectPaste: @escaping (Int64, PasteWriteMode) -> Void,
        onClose: @escaping () -> Void,
        onOpenAccessibilitySettings: @escaping () -> Void
    ) {
        self.store = store
        self.focusToken = focusToken
        self.previousAppName = previousAppName
        self.isAccessibilityTrusted = isAccessibilityTrusted
        self.onSelectPaste = onSelectPaste
        self.onClose = onClose
        self.onOpenAccessibilitySettings = onOpenAccessibilitySettings
    }

    public var body: some View {
        let metrics = SearchWindowMetrics(searchWindowHeight: store.searchWindowHeight)

        VStack(spacing: 0) {
            topBar
            horizontalCardStrip(metrics: metrics)
        }
        .frame(maxWidth: .infinity, minHeight: metrics.windowHeight, maxHeight: metrics.windowHeight)
        .background(.ultraThinMaterial)
        .overlay(alignment: .top) {
            Divider()
        }
        .overlay(alignment: .topTrailing) {
            if let banner = store.bannerMessage, !banner.isEmpty {
                toastBanner(banner)
                    .padding(.top, 8)
                    .padding(.trailing, 32)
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

            rightTagRegion
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.trailing, 32)
        }
        .frame(maxWidth: .infinity)
        .frame(height: SearchWindowMetrics.topBarHeight)
    }

    private var leftRegion: some View {
        HStack(spacing: 8) {
            if let appName = previousAppName, !appName.isEmpty {
                Text("Paste to \(appName)")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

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

            typeFilterMenu
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .background(Color.primary.opacity(0.07))
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
    }

    private var typeFilterMenu: some View {
        Menu {
            ForEach(SearchWindowMetrics.filterTypeChoices.indices, id: \.self) { idx in
                let choice = SearchWindowMetrics.filterTypeChoices[idx]
                Button {
                    store.selectKind(choice)
                } label: {
                    HStack {
                        Image(systemName: SearchWindowMetrics.symbolName(for: choice))
                        Text(choice.map { SearchWindowMetrics.defaultTypeTitle(for: $0) } ?? "All")
                        if store.selectedKind == choice {
                            Image(systemName: "checkmark")
                        }
                    }
                }
            }
        } label: {
            Image(systemName: SearchWindowMetrics.symbolName(for: store.selectedKind))
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(store.selectedKind == nil ? Color.accentColor : Color.accentColor)
                .frame(width: 24, height: 24)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(store.selectedKind.map { "Filter: \(SearchWindowMetrics.defaultTypeTitle(for: $0))" } ?? "Filter by type")
    }

    // MARK: - Tag Bar (matching SearchTagsView.kt)

    private var rightTagRegion: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(store.tags, id: \.id) { tag in
                    tagChip(tag)
                }

                Button {
                    newTagName = ""
                    isAddingTag = true
                } label: {
                    Image(systemName: "plus")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(Color.accentColor)
                        .frame(width: 28, height: 28)
                        .background(Color.primary.opacity(0.06))
                        .clipShape(Circle())
                }
                .buttonStyle(.plain)
                .help("New tag")
                .popover(isPresented: $isAddingTag) {
                    newTagPopover
                }
            }
            .padding(.horizontal, 4)
        }
    }

    private func tagChip(_ tag: PasteTagViewModel) -> some View {
        let isSelected = store.selectedTagId == tag.id
        let dotColor = ColorFormatting.swiftUIColor(fromArgb: Int32(truncatingIfNeeded: tag.color))

        return Button {
            store.toggleTagFilter(tag.id)
        } label: {
            HStack(spacing: 6) {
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
            .background(isSelected ? Color.accentColor.opacity(0.18) : Color.primary.opacity(0.06))
            .clipShape(Capsule())
        }
        .buttonStyle(.plain)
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

    // MARK: - Horizontal Card Strip (matching SidePasteboardContentView.kt)

    private func horizontalCardStrip(metrics: SearchWindowMetrics) -> some View {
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
                                    onSelect: {
                                        store.select(pasteId: card.id)
                                    },
                                    onDoubleTap: {
                                        onSelectPaste(card.id, .default)
                                    },
                                    onCopy: {
                                        store.copyPaste(pasteId: card.id)
                                    },
                                    onPaste: { mode in
                                        onSelectPaste(card.id, mode)
                                    },
                                    onOpenDetail: {
                                        store.openDetail(pasteId: card.id)
                                    },
                                    onToggleTag: { tagId in
                                        store.togglePasteTag(pasteId: card.id, tagId: tagId)
                                    },
                                    onRetryLoadTags: {
                                        store.loadPasteTagsIfNeeded(pasteId: card.id, forceRetry: true)
                                    },
                                    onDelete: {
                                        store.deletePaste(pasteId: card.id)
                                    }
                                )
                                .id(card.id)
                                .onAppear {
                                    store.loadPasteTagsIfNeeded(pasteId: card.id)
                                    if index >= max(0, store.items.count - 5) {
                                        store.loadMoreIfNeeded()
                                    }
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
                                .frame(width: 100, height: metrics.cardSize)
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
                }
            }
        }
        .padding(.bottom, SearchWindowMetrics.padding)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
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
        case .moveDown, .moveRight:
            store.moveSelection(delta: 1)
        case let .submit(primaryOnly):
            guard let selected = store.selectedCard else { return }
            onSelectPaste(selected.id, primaryOnly ? .primaryOnly : .default)
        case .cancel:
            if store.activeDetail != nil {
                store.closeDetail()
            } else {
                onClose()
            }
        }
    }
}
