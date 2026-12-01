import AppKit
import CrossPasteFFI
import SwiftUI

/// Inline markdown parser mirroring Kotlin `ChangeLogContentView.kt`:
/// supports `**bold**` spans and bare `http(s)://...` clickable links.
public enum ChangelogInlineParser {
    public enum Segment: Equatable, Sendable {
        case text(String)
        case bold(String)
        case link(url: String, display: String)
    }

    public static func parse(_ text: String) -> [Segment] {
        var result: [Segment] = []
        var cursor = text.startIndex

        while cursor < text.endIndex {
            guard let startRange = text.range(of: "**", range: cursor ..< text.endIndex) else {
                appendLinkified(String(text[cursor...]), to: &result)
                break
            }
            if cursor < startRange.lowerBound {
                appendLinkified(String(text[cursor ..< startRange.lowerBound]), to: &result)
            }
            let afterStart = startRange.upperBound
            guard let endRange = text.range(of: "**", range: afterStart ..< text.endIndex) else {
                appendLinkified(String(text[startRange.lowerBound...]), to: &result)
                break
            }
            let boldText = String(text[afterStart ..< endRange.lowerBound])
            if !boldText.isEmpty {
                result.append(.bold(boldText))
            }
            cursor = endRange.upperBound
        }
        return result
    }

    private static let urlRegex = try! NSRegularExpression(pattern: #"https?://\S+"#)
    private static let trailingPunctuation = CharacterSet(charactersIn: ".,;:)]。，）")

    private static func appendLinkified(_ text: String, to output: inout [Segment]) {
        guard !text.isEmpty else { return }
        let nsText = text as NSString
        let matches = urlRegex.matches(in: text, range: NSRange(location: 0, length: nsText.length))
        if matches.isEmpty {
            output.append(.text(text))
            return
        }

        var utf16Index = 0
        for match in matches {
            if match.range.location > utf16Index {
                let prefix = nsText.substring(with: NSRange(location: utf16Index, length: match.range.location - utf16Index))
                if !prefix.isEmpty {
                    output.append(.text(prefix))
                }
            }
            let rawMatch = nsText.substring(with: match.range)
            var trimmedUrl = rawMatch
            while let lastScalar = trimmedUrl.unicodeScalars.last, trailingPunctuation.contains(lastScalar) {
                trimmedUrl.unicodeScalars.removeLast()
            }
            let suffix = String(rawMatch.dropFirst(trimmedUrl.count))
            if !trimmedUrl.isEmpty {
                output.append(.link(url: trimmedUrl, display: trimmedUrl))
            }
            if !suffix.isEmpty {
                output.append(.text(suffix))
            }
            utf16Index = match.range.location + match.range.length
        }

        if utf16Index < nsText.length {
            let tail = nsText.substring(from: utf16Index)
            if !tail.isEmpty {
                output.append(.text(tail))
            }
        }
    }

    public static func attributedString(
        for text: String,
        baseColor: Color,
        linkColor: Color
    ) -> AttributedString {
        var attributed = AttributedString()
        for segment in parse(text) {
            switch segment {
            case let .text(s):
                var part = AttributedString(s)
                part.foregroundColor = baseColor
                attributed.append(part)
            case let .bold(s):
                var part = AttributedString(s)
                part.inlinePresentationIntent = .stronglyEmphasized
                part.foregroundColor = baseColor
                attributed.append(part)
            case let .link(url, display):
                var part = AttributedString(display)
                part.foregroundColor = linkColor
                part.underlineStyle = .single
                if let parsedURL = URL(string: url) {
                    part.link = parsedURL
                }
                attributed.append(part)
            }
        }
        return attributed
    }
}

/// 1:1 macOS implementation of Kotlin `ChangeLogContentView.kt`.
public struct ChangeLogView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var updateStore: UpdateCheckStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var showAll = false

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        updateStore: UpdateCheckStore
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.updateStore = updateStore
    }

    private var entries: [ChangelogEntry] {
        loadChangelogEntriesForLocale(locale: localeStore.snapshot.locale)
    }

    private var currentVersion: String {
        settingsStore.snapshot.appVersion
    }

    public var body: some View {
        let allEntries = entries
        let primaryEntry = allEntries.first { $0.version == currentVersion } ?? allEntries.first
        let restEntries = allEntries.filter { entry in
            guard let primaryEntry else { return true }
            return entry != primaryEntry
        }

        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                if let eval = updateStore.latestEvaluation, eval.hasUpdate {
                    updateAvailableBanner(eval)
                }

                if let primaryEntry {
                    changelogEntryView(primaryEntry)

                    if showAll {
                        ForEach(restEntries, id: \.version) { entry in
                            Rectangle()
                                .fill(theme.outlineVariant)
                                .frame(height: CrossPasteUISize.tiny5X)
                            changelogEntryView(entry)
                        }
                    }

                    if !restEntries.isEmpty {
                        Button {
                            withAnimation(.easeInOut(duration: 0.18)) {
                                showAll.toggle()
                            }
                        } label: {
                            Text(localeStore.t(showAll ? "changelog_show_less" : "changelog_view_full"))
                                .font(theme.font(size: 13, weight: .semibold))
                                .foregroundStyle(theme.primary)
                                .padding(.vertical, 4)
                        }
                        .buttonStyle(.plain)
                    }
                } else {
                    Text(localeStore.t("change_log_desc"))
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.vertical, 48)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.xLarge)
        }
        .onAppear {
            markChangelogSeenIfNeeded()
        }
        .onChange(of: settingsStore.snapshot.appVersion) { _, _ in
            markChangelogSeenIfNeeded()
        }
    }

    private func markChangelogSeenIfNeeded() {
        let current = settingsStore.snapshot.appVersion
        guard !current.isEmpty, settingsStore.snapshot.lastSeenChangelogVersion != current else {
            return
        }
        settingsStore.update(SettingsPatch(lastSeenChangelogVersion: current))
    }

    private func updateAvailableBanner(_ eval: UpdateCheckEvaluation) -> some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small) {
            Text("\(localeStore.t("update_available")) v\(eval.latestVersion)")
                .font(theme.font(size: 14, weight: .semibold))
                .foregroundStyle(theme.onPrimaryContainer)

            CrossPasteDialogButton(
                title: localeStore.t("update_download"),
                type: .filled
            ) {
                updateStore.triggerUpdateAction()
            }
        }
        .padding(CrossPasteUISize.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.primaryContainer)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private func changelogEntryView(_ entry: ChangelogEntry) -> some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small) {
            HStack(alignment: .firstTextBaseline, spacing: CrossPasteUISize.tiny) {
                Text("v\(entry.version)")
                    .font(theme.font(size: 20, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                Text(entry.date)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
            }

            ForEach(Array(entry.body.enumerated()), id: \.offset) { _, line in
                changelogLineView(line)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func changelogLineView(_ line: String) -> some View {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        if trimmed.isEmpty {
            Spacer().frame(height: CrossPasteUISize.tiny)
        } else if trimmed.hasPrefix("## ") {
            let heading = String(trimmed.dropFirst(3)).trimmingCharacters(in: .whitespaces)
            Text(ChangelogInlineParser.attributedString(
                for: heading,
                baseColor: theme.onSurface,
                linkColor: theme.primary
            ))
            .font(theme.font(size: 14, weight: .semibold))
            .fixedSize(horizontal: false, vertical: true)
        } else if trimmed.hasPrefix("- ") {
            let content = String(trimmed.dropFirst(2)).trimmingCharacters(in: .whitespaces)
            HStack(alignment: .top, spacing: CrossPasteUISize.tiny) {
                Text("•")
                    .font(theme.font(size: 13, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                Text(ChangelogInlineParser.attributedString(
                    for: content,
                    baseColor: theme.onSurfaceVariant,
                    linkColor: theme.primary
                ))
                .font(theme.font(size: 13, weight: .regular))
                .fixedSize(horizontal: false, vertical: true)
            }
        } else {
            Text(ChangelogInlineParser.attributedString(
                for: trimmed,
                baseColor: theme.onSurfaceVariant,
                linkColor: theme.primary
            ))
            .font(theme.font(size: 13, weight: .regular))
            .fixedSize(horizontal: false, vertical: true)
            .padding(.leading, CrossPasteUISize.small3X)
        }
    }
}
