import AppKit
import CrossPasteFFI
import SwiftUI

/// 1:1 native SwiftUI port of Kotlin `SidePasteItemView` + `SidePasteLayoutView` +
/// `SidePasteTitleView` + `SidePreviewView` + `Top9IndexView`.
public struct PasteCardRowView: View {
    public let card: PasteCardViewModel
    public let index: Int
    public let metrics: SearchWindowMetrics
    public let isSelected: Bool
    public let showTop9: Bool
    public let relativeTime: String
    public let tags: [PasteTagViewModel]
    public let pasteTagsState: PasteTagsLoadState
    public let onSelect: () -> Void
    public let onDoubleTap: () -> Void
    public let onCopy: () -> Void
    public let onPaste: (PasteWriteMode) -> Void
    public let onOpenDetail: () -> Void
    public let onToggleTag: (Int64) -> Void
    public let onRetryLoadTags: () -> Void
    public let onDelete: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    public init(
        card: PasteCardViewModel,
        index: Int,
        metrics: SearchWindowMetrics,
        isSelected: Bool,
        showTop9: Bool,
        relativeTime: String,
        tags: [PasteTagViewModel],
        pasteTagsState: PasteTagsLoadState = .loaded([]),
        onSelect: @escaping () -> Void,
        onDoubleTap: @escaping () -> Void,
        onCopy: @escaping () -> Void,
        onPaste: @escaping (PasteWriteMode) -> Void,
        onOpenDetail: @escaping () -> Void,
        onToggleTag: @escaping (Int64) -> Void,
        onRetryLoadTags: @escaping () -> Void = {},
        onDelete: @escaping () -> Void
    ) {
        self.card = card
        self.index = index
        self.metrics = metrics
        self.isSelected = isSelected
        self.showTop9 = showTop9
        self.relativeTime = relativeTime
        self.tags = tags
        self.pasteTagsState = pasteTagsState
        self.onSelect = onSelect
        self.onDoubleTap = onDoubleTap
        self.onCopy = onCopy
        self.onPaste = onPaste
        self.onOpenDetail = onOpenDetail
        self.onToggleTag = onToggleTag
        self.onRetryLoadTags = onRetryLoadTags
        self.onDelete = onDelete
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: SearchWindowMetrics.cardCornerRadius, style: .continuous)

        ZStack(alignment: .bottomLeading) {
            VStack(spacing: 0) {
                titleHeader
                contentArea
            }
            .frame(width: metrics.cardSize, height: metrics.cardSize)
            .background(Color(nsColor: .controlBackgroundColor))
            .clipShape(shape)
            .overlay(
                shape.strokeBorder(
                    isSelected ? Color.accentColor : Color.primary.opacity(isHovered ? 0.22 : 0.10),
                    lineWidth: isSelected ? SearchWindowMetrics.selectionBorderWidth : 0.5
                )
            )
            .shadow(color: .black.opacity(isHovered ? 0.18 : 0.08), radius: isHovered ? 4 : 1.5, y: 1)

            if showTop9 && index < 9 {
                top9Badge
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardSize)
        .contentShape(shape)
        .onHover { hovering in
            isHovered = hovering
        }
        .onTapGesture(count: 2) {
            onSelect()
            onDoubleTap()
        }
        .onTapGesture(count: 1) {
            onSelect()
        }
        .contextMenu {
            Button("Paste") {
                onPaste(.default)
            }
            Button("Paste Primary Category") {
                onPaste(.primaryOnly)
            }
            Button("Copy") {
                onCopy()
            }
            Button("Quick Preview…") {
                onOpenDetail()
            }

            Divider()

            Menu("Tags") {
                if tags.isEmpty {
                    Text("No tags")
                } else {
                    switch pasteTagsState {
                    case .loading:
                        Text("Loading tags…")
                        ForEach(tags, id: \.id) { tag in
                            Button {} label: {
                                Label(tag.name, systemImage: "tag.fill")
                            }
                            .disabled(true)
                        }
                    case .failed:
                        Button("Retry Loading Tags") {
                            onRetryLoadTags()
                        }
                        Divider()
                        ForEach(tags, id: \.id) { tag in
                            Button {} label: {
                                Label(tag.name, systemImage: "tag.fill")
                            }
                            .disabled(true)
                        }
                    case .loaded(let linkedTagIds):
                        ForEach(tags, id: \.id) { tag in
                            Toggle(
                                isOn: Binding(
                                    get: { linkedTagIds.contains(tag.id) },
                                    set: { _ in onToggleTag(tag.id) }
                                )
                            ) {
                                Label(tag.name, systemImage: "tag.fill")
                            }
                        }
                    }
                }
            }

            Divider()

            Button("Delete", role: .destructive) {
                onDelete()
            }
        }
    }

    private var titleHeader: some View {
        let isDark = colorScheme == .dark
        let bgArgb = SearchWindowMetrics.headerBackgroundArgb(for: card.kind, isDark: isDark)
        let fg = SearchWindowMetrics.bestTextColor(forBackgroundArgb: bgArgb)

        return HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(card.title ?? SearchWindowMetrics.defaultTypeTitle(for: card.kind))
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(fg)
                    .lineLimit(1)
                    .truncationMode(.tail)

                if !relativeTime.isEmpty {
                    Text(relativeTime)
                        .font(.system(size: 11))
                        .foregroundStyle(fg.opacity(0.85))
                        .lineLimit(1)
                }
            }

            Spacer(minLength: 0)

            sourceOrTypeIcon(foreground: fg)
        }
        .padding(.leading, 16)
        .padding(.trailing, 12)
        .frame(width: metrics.cardSize, height: metrics.cardTitleHeight)
        .background(ColorFormatting.swiftUIColor(fromArgb: bgArgb))
    }

    @ViewBuilder
    private func sourceOrTypeIcon(foreground: Color) -> some View {
        if let iconPath = card.sourceIconPath {
            AsyncCachedImage(
                path: iconPath,
                maxPixelSize: 64,
                placeholder: {
                    Image(systemName: SearchWindowMetrics.symbolName(for: card.kind))
                        .font(.system(size: 20, weight: .medium))
                        .foregroundStyle(foreground.opacity(0.9))
                },
                failure: {
                    Image(systemName: SearchWindowMetrics.symbolName(for: card.kind))
                        .font(.system(size: 20, weight: .medium))
                        .foregroundStyle(foreground.opacity(0.9))
                }
            )
            .frame(width: 30, height: 30)
            .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        } else {
            Image(systemName: SearchWindowMetrics.symbolName(for: card.kind))
                .font(.system(size: 20, weight: .medium))
                .foregroundStyle(foreground.opacity(0.9))
                .frame(width: 30, height: 30)
        }
    }

    @ViewBuilder
    private var contentArea: some View {
        if card.isLoading {
            VStack(spacing: 8) {
                ProgressView()
                    .controlSize(.small)
                Text("Loading…")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }
            .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
        } else {
            switch card.kind {
            case .color:
                colorContent
            case .image:
                imageContent
            case .url:
                urlContent
            case .file:
                fileContent
            case .text, .html, .rtf, .unknown:
                textContent
            }
        }
    }

    private var textContent: some View {
        ZStack(alignment: .bottom) {
            Text(card.preview.isEmpty ? "Empty" : card.preview)
                .font(.system(size: 13))
                .foregroundStyle(.primary)
                .lineLimit(9)
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .padding(12)

            if let charCount = card.charCount {
                bottomGradientBar(text: "\(charCount) characters")
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    private var colorContent: some View {
        let argb = card.colorArgb ?? Int32(bitPattern: 0xFF80_8080)
        let color = ColorFormatting.swiftUIColor(fromArgb: argb)
        let fg = SearchWindowMetrics.bestTextColor(forBackgroundArgb: argb)
        return ZStack {
            color
            Text(ColorFormatting.hexString(fromArgb: argb))
                .font(.system(size: 20, weight: .semibold, design: .monospaced))
                .foregroundStyle(fg)
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    private var imageContent: some View {
        ZStack {
            if let path = card.thumbnailPath {
                AsyncCachedImage(
                    path: path,
                    maxPixelSize: 512,
                    placeholder: {
                        ProgressView()
                            .controlSize(.small)
                    },
                    failure: {
                        Image(systemName: "photo")
                            .font(.system(size: 36))
                            .foregroundStyle(.secondary)
                    }
                )
                .padding(6)
            } else {
                Image(systemName: "photo")
                    .font(.system(size: 36))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    private var urlContent: some View {
        VStack(spacing: 0) {
            ZStack {
                Image(systemName: "globe")
                    .font(.system(size: 40))
                    .foregroundStyle(.secondary.opacity(0.65))
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            VStack(alignment: .leading, spacing: 2) {
                if let urlTitle = card.urlTitle, !urlTitle.isEmpty {
                    Text(urlTitle)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                }
                Text(card.urlRaw ?? card.preview)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .lineLimit(card.urlTitle == nil ? 2 : 1)
            }
            .padding(.horizontal, 10)
            .frame(width: metrics.cardSize, height: SearchWindowMetrics.bottomBarHeight, alignment: .leading)
            .background(Color.primary.opacity(0.05))
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    private var fileContent: some View {
        VStack(spacing: 0) {
            ZStack(alignment: .topTrailing) {
                Image(systemName: (card.fileCount ?? 1) > 1 ? "doc.on.doc" : "doc.fill")
                    .font(.system(size: 42))
                    .foregroundStyle(.secondary.opacity(0.75))

                if let count = card.fileCount, count > 1 {
                    Text("\(count)")
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.accentColor)
                        .clipShape(Capsule())
                        .offset(x: 10, y: -6)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            VStack(alignment: .leading, spacing: 2) {
                Text(card.primaryFileName ?? card.preview)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(2)
            }
            .padding(.horizontal, 10)
            .frame(width: metrics.cardSize, height: SearchWindowMetrics.bottomBarHeight, alignment: .leading)
            .background(Color.primary.opacity(0.05))
        }
        .frame(width: metrics.cardSize, height: metrics.cardContentHeight)
    }

    private func bottomGradientBar(text: String) -> some View {
        Text(text)
            .font(.system(size: 11))
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 6)
            .background(
                LinearGradient(
                    colors: [
                        Color(nsColor: .controlBackgroundColor).opacity(0),
                        Color(nsColor: .controlBackgroundColor).opacity(0.92),
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
            )
    }

    private var top9Badge: some View {
        Text("#\(index + 1)")
            .font(.system(size: 10, weight: .bold, design: .monospaced))
            .foregroundStyle(.white)
            .frame(width: 24, height: 16)
            .background(Color.accentColor)
            .clipShape(RoundedRectangle(cornerRadius: 3, style: .continuous))
            .padding(.leading, 16)
            .padding(.bottom, 8)
    }
}
