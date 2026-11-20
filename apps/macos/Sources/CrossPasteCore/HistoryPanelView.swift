import CrossPasteFFI
import SwiftUI

public struct HistoryPanelView: View {
    @ObservedObject public var store: HistoryStore
    public let focusToken: Int
    public let isAccessibilityTrusted: Bool
    public let onSelectPaste: (Int64, PasteWriteMode) -> Void
    public let onClose: () -> Void
    public let onOpenAccessibilitySettings: () -> Void

    public init(
        store: HistoryStore,
        focusToken: Int,
        isAccessibilityTrusted: Bool,
        onSelectPaste: @escaping (Int64, PasteWriteMode) -> Void,
        onClose: @escaping () -> Void,
        onOpenAccessibilitySettings: @escaping () -> Void
    ) {
        self.store = store
        self.focusToken = focusToken
        self.isAccessibilityTrusted = isAccessibilityTrusted
        self.onSelectPaste = onSelectPaste
        self.onClose = onClose
        self.onOpenAccessibilitySettings = onOpenAccessibilitySettings
    }

    public var body: some View {
        VStack(spacing: 0) {
            searchBar
            Divider()
            statusBanners
            listSection
            Divider()
            footerBar
        }
        .frame(width: 480, height: 540)
        .background(.ultraThinMaterial)
    }

    private var searchBar: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(.secondary)

            IMESearchField(
                text: Binding(
                    get: { store.searchText },
                    set: { store.updateSearchText($0) }
                ),
                placeholder: "Search clipboard history…",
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
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
    }

    @ViewBuilder
    private var statusBanners: some View {
        if case let .unavailable(reason) = store.syncStatus {
            HStack(spacing: 6) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
                    .font(.system(size: 11))
                Text("Sync unavailable: \(reason) (local clipboard history still active)")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
            .background(Color.orange.opacity(0.10))
            Divider()
        }

        if let banner = store.bannerMessage, !banner.isEmpty {
            HStack(spacing: 6) {
                Image(systemName: "info.circle.fill")
                    .foregroundStyle(.blue)
                    .font(.system(size: 11))
                Text(banner)
                    .font(.system(size: 11))
                    .foregroundStyle(.primary)
                    .lineLimit(2)
                Spacer(minLength: 0)
                Button {
                    store.bannerMessage = nil
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
            .background(Color.accentColor.opacity(0.10))
            Divider()
        }
    }

    private var listSection: some View {
        Group {
            if store.items.isEmpty {
                VStack(spacing: 8) {
                    Spacer()
                    Image(systemName: store.searchText.isEmpty ? "clipboard" : "magnifyingglass")
                        .font(.system(size: 28))
                        .foregroundStyle(.tertiary)
                    Text(store.searchText.isEmpty ? "No clipboard history yet" : "No matching items")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(.secondary)
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(spacing: 6) {
                            ForEach(store.items, id: \.id) { card in
                                PasteCardRowView(
                                    card: card,
                                    isSelected: store.selectedPasteId == card.id,
                                    onSelect: {
                                        store.select(pasteId: card.id)
                                    },
                                    onPaste: {
                                        guard store.isSnapshotCurrent else { return }
                                        onSelectPaste(card.id, .default)
                                    }
                                )
                                .id(card.id)
                                .onAppear {
                                    if card.id == store.items.last?.id {
                                        store.loadMoreIfNeeded()
                                    }
                                }
                            }

                            if store.isLoadingMore {
                                ProgressView()
                                    .controlSize(.small)
                                    .padding(.vertical, 8)
                            }
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 8)
                    }
                    .onChange(of: store.selectedPasteId) { _, newId in
                        guard let newId else { return }
                        withAnimation(.easeOut(duration: 0.10)) {
                            proxy.scrollTo(newId, anchor: .center)
                        }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var footerBar: some View {
        HStack(spacing: 10) {
            Text("↑↓ Select  ·  ↵ Paste  ·  ⇧↵ Plain  ·  Esc Close")
                .font(.system(size: 10.5))
                .foregroundStyle(.secondary)

            Spacer()

            if !isAccessibilityTrusted {
                Button {
                    onOpenAccessibilitySettings()
                } label: {
                    HStack(spacing: 3) {
                        Image(systemName: "hand.raised.fill")
                            .font(.system(size: 10))
                        Text("Copy-only")
                            .font(.system(size: 10.5, weight: .medium))
                    }
                    .foregroundStyle(.orange)
                }
                .buttonStyle(.plain)
                .help("Accessibility permission not granted. Selecting an item copies to clipboard for manual ⌘V. Click to open Privacy & Security settings.")
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 7)
    }

    private func handleKeyCommand(_ command: IMEKeyCommand) {
        switch command {
        case .moveUp:
            store.moveSelection(delta: -1)
        case .moveDown:
            store.moveSelection(delta: 1)
        case let .submit(primaryOnly):
            if store.isSnapshotCurrent, let card = store.selectedCard {
                onSelectPaste(card.id, primaryOnly ? .primaryOnly : .default)
            }
        case .cancel:
            onClose()
        }
    }
}
