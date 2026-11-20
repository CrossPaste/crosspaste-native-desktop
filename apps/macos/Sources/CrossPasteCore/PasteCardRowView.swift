import AppKit
import CrossPasteFFI
import SwiftUI

struct AsyncPathImage: View {
    let path: String
    let maxPixelSize: Int
    @State private var image: NSImage?

    var body: some View {
        Group {
            if let image {
                Image(nsImage: image)
                    .resizable()
                    .interpolation(.high)
            } else {
                Color.primary.opacity(0.06)
            }
        }
        .task(id: path) {
            if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPixelSize) {
                image = cached
                return
            }
            ImageCache.shared.loadImage(path: path, maxPixelSize: maxPixelSize) { loaded in
                image = loaded
            }
        }
    }
}

public struct PasteCardRowView: View {
    public let card: PasteCardViewModel
    public let isSelected: Bool
    public let onSelect: () -> Void
    public let onPaste: () -> Void

    public init(
        card: PasteCardViewModel,
        isSelected: Bool,
        onSelect: @escaping () -> Void,
        onPaste: @escaping () -> Void
    ) {
        self.card = card
        self.isSelected = isSelected
        self.onSelect = onSelect
        self.onPaste = onPaste
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            headerRow
            contentBody
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .fill(isSelected ? Color.accentColor.opacity(0.18) : Color.primary.opacity(0.035))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(
                    isSelected ? Color.accentColor.opacity(0.65) : Color.primary.opacity(0.06),
                    lineWidth: isSelected ? 1.25 : 0.5
                )
        )
        .contentShape(Rectangle())
        .onTapGesture(count: 2) {
            onSelect()
            onPaste()
        }
        .onTapGesture(count: 1) {
            onSelect()
        }
    }

    private var headerRow: some View {
        HStack(spacing: 6) {
            if let iconPath = card.sourceIconPath, !iconPath.isEmpty {
                AsyncPathImage(path: iconPath, maxPixelSize: 32)
                    .aspectRatio(contentMode: .fit)
                    .frame(width: 15, height: 15)
                    .clipShape(RoundedRectangle(cornerRadius: 3, style: .continuous))
            } else {
                Image(systemName: kindSymbol)
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 15, height: 15)
            }

            Text(card.sourceApp ?? kindLabel)
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(.secondary)
                .lineLimit(1)

            Text(kindLabel)
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 5)
                .padding(.vertical, 1)
                .background(Color.primary.opacity(0.07), in: Capsule())

            if let fileCount = card.fileCount, fileCount > 0 {
                Text("\(fileCount) \(fileCount == 1 ? "file" : "files")")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(Color.primary.opacity(0.07), in: Capsule())
            }

            if card.isRemote {
                Image(systemName: "network")
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)
                    .help("Synced from remote device")
            }

            if card.favorite {
                Image(systemName: "star.fill")
                    .font(.system(size: 10))
                    .foregroundStyle(.yellow)
            }

            if card.isLoading {
                ProgressView()
                    .controlSize(.mini)
            }

            Spacer(minLength: 4)

            let sizeText = ColorFormatting.formatByteCount(card.sizeBytes)
            if !sizeText.isEmpty && (card.kind == .image || card.kind == .file) {
                Text(sizeText)
                    .font(.system(size: 10))
                    .foregroundStyle(.tertiary)
            }

            Text(ColorFormatting.formatTimestamp(ms: card.createdAtMs))
                .font(.system(size: 10))
                .foregroundStyle(.tertiary)
        }
    }

    @ViewBuilder
    private var contentBody: some View {
        switch card.kind {
        case .color:
            HStack(spacing: 10) {
                if let argb = card.colorArgb {
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .fill(ColorFormatting.swiftUIColor(fromArgb: argb))
                        .frame(width: 34, height: 24)
                        .overlay(
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .strokeBorder(Color.primary.opacity(0.2), lineWidth: 0.5)
                        )
                    Text(card.preview.isEmpty ? ColorFormatting.hexString(fromArgb: argb) : card.preview)
                        .font(.system(size: 13, weight: .medium, design: .monospaced))
                        .lineLimit(1)
                } else {
                    previewText
                }
            }

        case .image:
            HStack(alignment: .center, spacing: 10) {
                if let thumbPath = card.thumbnailPath, !thumbPath.isEmpty {
                    AsyncPathImage(path: thumbPath, maxPixelSize: 160)
                        .aspectRatio(contentMode: .fill)
                        .frame(width: 72, height: 48)
                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .strokeBorder(Color.primary.opacity(0.1), lineWidth: 0.5)
                        )
                }
                VStack(alignment: .leading, spacing: 2) {
                    if let title = card.title {
                        Text(title)
                            .font(.system(size: 12.5, weight: .semibold))
                            .lineLimit(1)
                    }
                    Text(card.preview.isEmpty ? "Image" : card.preview)
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }

        default:
            VStack(alignment: .leading, spacing: 2) {
                if let title = card.title {
                    Text(title)
                        .font(.system(size: 12.5, weight: .semibold))
                        .lineLimit(1)
                }
                previewText
            }
        }
    }

    private var previewText: some View {
        Text(card.preview.isEmpty ? "(Empty)" : card.preview)
            .font(.system(size: 13))
            .foregroundStyle(card.preview.isEmpty ? .tertiary : .primary)
            .lineLimit(3)
            .multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var kindLabel: String {
        switch card.kind {
        case .text: return "Text"
        case .html: return "HTML"
        case .url: return "URL"
        case .rtf: return "RTF"
        case .image: return "Image"
        case .file: return "File"
        case .color: return "Color"
        case .unknown: return "Item"
        }
    }

    private var kindSymbol: String {
        switch card.kind {
        case .text: return "doc.text"
        case .html: return "chevron.left.forwardslash.chevron.right"
        case .url: return "link"
        case .rtf: return "doc.richtext"
        case .image: return "photo"
        case .file: return "doc"
        case .color: return "paintpalette"
        case .unknown: return "doc.questionmark"
        }
    }
}
