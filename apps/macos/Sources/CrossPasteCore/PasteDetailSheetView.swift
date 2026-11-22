import AppKit
import CrossPasteFFI
import SwiftUI

/// On-demand detail preview sheet displaying full content for a single clipboard item
/// (full text, image preview + pixel dimensions, file list, color swatch, URL, and tag toggles).
public struct PasteDetailSheetView: View {
    public let detail: PasteDetailViewModel
    public let tags: [PasteTagViewModel]
    public let relativeTime: String
    @ObservedObject private var localeStore: LocaleStore
    public let onCopy: () -> Void
    public let onPaste: (PasteWriteMode) -> Void
    public let onToggleTag: (Int64) -> Void
    public let onDelete: () -> Void
    public let onClose: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.displayScale) private var displayScale

    @MainActor
    public init(
        detail: PasteDetailViewModel,
        tags: [PasteTagViewModel],
        relativeTime: String,
        localeStore: LocaleStore? = nil,
        onCopy: @escaping () -> Void,
        onPaste: @escaping (PasteWriteMode) -> Void,
        onToggleTag: @escaping (Int64) -> Void,
        onDelete: @escaping () -> Void,
        onClose: @escaping () -> Void
    ) {
        self.detail = detail
        self.tags = tags
        self.relativeTime = relativeTime
        self._localeStore = ObservedObject(wrappedValue: localeStore ?? LocaleStore())
        self.onCopy = onCopy
        self.onPaste = onPaste
        self.onToggleTag = onToggleTag
        self.onDelete = onDelete
        self.onClose = onClose
    }

    public var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            contentBody
            if !tags.isEmpty {
                Divider()
                tagStrip
            }
            Divider()
            footer
        }
        .frame(width: 520, height: 420)
        .background(.regularMaterial)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
    }

    private var header: some View {
        let isDark = colorScheme == .dark
        let bgArgb = SearchWindowMetrics.headerBackgroundArgb(for: detail.kind, isDark: isDark)
        let fg = SearchWindowMetrics.bestTextColor(forBackgroundArgb: bgArgb)

        return HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(detail.title ?? SearchWindowMetrics.defaultTypeTitle(for: detail.kind))
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(fg)
                    .lineLimit(1)

                HStack(spacing: 8) {
                    if !relativeTime.isEmpty {
                        Text(relativeTime)
                    }
                    if let source = detail.sourceApp, !source.isEmpty {
                        Text("· \(source)")
                    }
                    if let width = detail.imageWidth, let height = detail.imageHeight {
                        Text("· \(width)×\(height) px")
                    }
                    let sizeText = ColorFormatting.formatByteCount(detail.sizeBytes)
                    if !sizeText.isEmpty {
                        Text("· \(sizeText)")
                    }
                }
                .font(.system(size: 11))
                .foregroundStyle(fg.opacity(0.85))
                .lineLimit(1)
            }

            Spacer(minLength: 0)

            if let iconPath = detail.sourceIconPath {
                let sizePx = max(Int((28 * displayScale).rounded()), 1)
                AsyncCachedImage(
                    path: iconPath,
                    maxPixelSize: SourceIconCropper.trimRequestSize(sizePx: sizePx),
                    transform: .alphaTrim,
                    placeholder: {
                        Image(systemName: SearchWindowMetrics.symbolName(for: detail.kind))
                            .font(.system(size: 18))
                            .foregroundStyle(fg)
                    },
                    failure: {
                        Image(systemName: SearchWindowMetrics.symbolName(for: detail.kind))
                            .font(.system(size: 18))
                            .foregroundStyle(fg)
                    }
                )
                .frame(width: 28, height: 28)
            } else {
                Image(systemName: SearchWindowMetrics.symbolName(for: detail.kind))
                    .font(.system(size: 18))
                    .foregroundStyle(fg)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(ColorFormatting.swiftUIColor(fromArgb: bgArgb))
    }

    @ViewBuilder
    private var contentBody: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                switch detail.kind {
                case .color:
                    if let argb = detail.colorArgb {
                        let color = ColorFormatting.swiftUIColor(fromArgb: argb)
                        let fg = SearchWindowMetrics.bestTextColor(forBackgroundArgb: argb)
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .fill(color)
                            .frame(height: 160)
                            .overlay {
                                Text(ColorFormatting.hexString(fromArgb: argb))
                                    .font(.system(size: 24, weight: .semibold, design: .monospaced))
                                    .foregroundStyle(fg)
                                    .textSelection(.enabled)
                            }
                    }

                case .image:
                    if let path = detail.imagePath {
                        HStack {
                            Spacer(minLength: 0)
                            AsyncCachedImage(
                                path: path,
                                maxPixelSize: 1024,
                                placeholder: {
                                    ProgressView()
                                },
                                failure: {
                                    VStack(spacing: 6) {
                                        Image(systemName: "photo")
                                            .font(.system(size: 36))
                                            .foregroundStyle(.secondary)
                                        Text("Preview unavailable")
                                            .font(.system(size: 12))
                                            .foregroundStyle(.secondary)
                                    }
                                    .frame(height: 120)
                                }
                            )
                            .frame(maxHeight: 240)
                            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                            Spacer(minLength: 0)
                        }
                    }
                    if !detail.filePaths.isEmpty {
                        fileListView(detail.filePaths)
                    }

                case .file:
                    fileListView(detail.filePaths)

                case .url:
                    if let title = detail.urlTitle, !title.isEmpty {
                        Text(title)
                            .font(.system(size: 14, weight: .semibold))
                            .textSelection(.enabled)
                    }
                    if let raw = detail.url, !raw.isEmpty {
                        Text(raw)
                            .font(.system(size: 13, design: .monospaced))
                            .foregroundStyle(.blue)
                            .textSelection(.enabled)
                    }

                case .text, .html, .rtf, .unknown:
                    let bodyText = detail.fullText ?? detail.html ?? detail.rtf ?? ""
                    if bodyText.isEmpty {
                        Text("No text preview available.")
                            .font(.system(size: 13))
                            .foregroundStyle(.secondary)
                    } else {
                        Text(bodyText)
                            .font(.system(size: 13))
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .textSelection(.enabled)
                    }
                }
            }
            .padding(16)
        }
    }

    private func fileListView(_ paths: [String]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("\(paths.count) file\(paths.count == 1 ? "" : "s")")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(.secondary)
            ForEach(paths, id: \.self) { path in
                HStack(spacing: 8) {
                    Image(systemName: "doc")
                        .foregroundStyle(.secondary)
                    Text(URL(fileURLWithPath: path).lastPathComponent)
                        .font(.system(size: 13, weight: .medium))
                        .lineLimit(1)
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 4)
                .padding(.horizontal, 8)
                .background(Color.primary.opacity(0.04))
                .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                .help(path)
            }
        }
    }

    private var tagStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(tags, id: \.id) { tag in
                    let isLinked = detail.tagIds.contains(tag.id)
                    let tagColor = ColorFormatting.swiftUIColor(fromArgb: Int32(truncatingIfNeeded: tag.color))
                    Button {
                        onToggleTag(tag.id)
                    } label: {
                        HStack(spacing: 5) {
                            Circle()
                                .fill(tagColor)
                                .frame(width: 8, height: 8)
                            Text(tag.name)
                                .font(.system(size: 11, weight: isLinked ? .semibold : .regular))
                            if isLinked {
                                Image(systemName: "checkmark")
                                    .font(.system(size: 9, weight: .bold))
                            }
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(isLinked ? Color.accentColor.opacity(0.18) : Color.primary.opacity(0.06))
                        .clipShape(Capsule())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
    }

    private var footer: some View {
        HStack(spacing: 10) {
            Button(role: .destructive) {
                onDelete()
            } label: {
                Label(localeStore.t("delete"), systemImage: "trash")
            }

            Spacer(minLength: 0)

            Button(localeStore.t("copy")) {
                onCopy()
            }
            Button(localeStore.t("paste_primary_type")) {
                onPaste(.primaryOnly)
            }
            Button(localeStore.t("paste")) {
                onPaste(.default)
            }
            .keyboardShortcut(.defaultAction)

            Button(localeStore.t("cancel")) {
                onClose()
            }
            .keyboardShortcut(.cancelAction)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }
}
