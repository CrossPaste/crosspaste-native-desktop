import AppKit
import CrossPasteFFI
import SwiftUI
import Vision

// MARK: - OCR Language Catalog (Kotlin `DesktopOCRModule` <-> macOS Apple Vision)

public struct OCRLanguageOption: Identifiable, Equatable, Sendable {
    public let id: String            // Kotlin trainedData code (e.g. "eng", "chi_sim")
    public let localeCode: String    // CrossPaste locale code (e.g. "en", "zh", "zh-Hant")
    public let visionCode: String    // Apple Vision BCP-47 recognition language (e.g. "en-US", "zh-Hans")
    public let displayName: String

    public init(id: String, localeCode: String, visionCode: String, displayName: String) {
        self.id = id
        self.localeCode = localeCode
        self.visionCode = visionCode
        self.displayName = displayName
    }
}

public enum OCRLanguageCatalog {
    /// All 10 supported CrossPaste OCR languages in Kotlin `SupportedLanguages.LANGUAGE_LIST` order.
    public static let allLanguages: [OCRLanguageOption] = [
        OCRLanguageOption(id: "deu", localeCode: "de", visionCode: "de-DE", displayName: "Deutsch"),
        OCRLanguageOption(id: "eng", localeCode: "en", visionCode: "en-US", displayName: "English"),
        OCRLanguageOption(id: "spa", localeCode: "es", visionCode: "es-ES", displayName: "Español"),
        OCRLanguageOption(id: "fas", localeCode: "fa", visionCode: "fa-IR", displayName: "فارسی"),
        OCRLanguageOption(id: "fra", localeCode: "fr", visionCode: "fr-FR", displayName: "Français"),
        OCRLanguageOption(id: "kor", localeCode: "ko", visionCode: "ko-KR", displayName: "한국어"),
        OCRLanguageOption(id: "jpn", localeCode: "ja", visionCode: "ja-JP", displayName: "日本語"),
        OCRLanguageOption(id: "por", localeCode: "pt", visionCode: "pt-BR", displayName: "Português"),
        OCRLanguageOption(id: "chi_sim", localeCode: "zh", visionCode: "zh-Hans", displayName: "简体中文"),
        OCRLanguageOption(id: "chi_tra", localeCode: "zh-Hant", visionCode: "zh-Hant", displayName: "繁體中文"),
    ]

    /// Splits Kotlin `+`-delimited `ocrLanguage` config into ordered trainedData codes.
    public static func splitConfig(_ raw: String) -> [String] {
        var seen = Set<String>()
        var result: [String] = []
        for token in raw.split(separator: "+") {
            let trimmed = token.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty, seen.insert(trimmed).inserted {
                result.append(trimmed)
            }
        }
        return result
    }

    /// Joins ordered trainedData codes into Kotlin `ocrLanguage` config format (`"eng+chi_sim"`).
    public static func joinConfig(_ codes: [String]) -> String {
        codes.filter { !$0.isEmpty }.joined(separator: "+")
    }

    private static let cachedSupportedVisionCodes: Set<String> = {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        return Set((try? request.supportedRecognitionLanguages()) ?? [])
    }()

    /// Returns the BCP-47 language codes supported by macOS Apple Vision's accurate text recognizer.
    public static func supportedVisionLanguages() -> Set<String> {
        cachedSupportedVisionCodes
    }

    /// Returns whether `option` is supported by the active Apple Vision recognizer.
    public static func isSupported(
        _ option: OCRLanguageOption,
        supportedVisionCodes: Set<String>? = nil
    ) -> Bool {
        let supported = supportedVisionCodes ?? cachedSupportedVisionCodes
        return supported.contains { $0.caseInsensitiveCompare(option.visionCode) == .orderedSame }
    }

    /// Resolves loaded `OCRLanguageOption` entries in user-configured priority order.
    public static func loadedOptions(for raw: String) -> [OCRLanguageOption] {
        splitConfig(raw).compactMap { code in
            allLanguages.first { $0.id == code }
        }
    }

    /// Returns any loaded options (e.g. migrated from Kotlin Tesseract config) not supported by Vision.
    public static func unsupportedLoadedOptions(
        for raw: String,
        supportedVisionCodes: Set<String>? = nil
    ) -> [OCRLanguageOption] {
        loadedOptions(for: raw).filter { !isSupported($0, supportedVisionCodes: supportedVisionCodes) }
    }

    /// Maps Kotlin `ocrLanguage` config to Apple Vision `VNRecognizeTextRequest.recognitionLanguages`,
    /// omitting languages not supported by Vision so callers cleanly fall back to auto-detection
    /// when no supported preferred languages remain.
    public static func visionRecognitionLanguages(
        for raw: String,
        supportedVisionCodes: Set<String>? = nil
    ) -> [String] {
        loadedOptions(for: raw)
            .filter { isSupported($0, supportedVisionCodes: supportedVisionCodes) }
            .map(\.visionCode)
    }
}

// MARK: - Extensions Hub (`ExtensionContentView.kt` + `ProxySection.kt`)

public struct ExtensionHubView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var notificationStore: NotificationStore
    @ObservedObject public var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme
    @State private var isProxyExpanded = false

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        notificationStore: NotificationStore,
        router: MainWindowRouter
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.notificationStore = notificationStore
        self.router = router
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                ProxySectionCard(
                    localeStore: localeStore,
                    settingsStore: settingsStore,
                    notificationStore: notificationStore,
                    isExpanded: $isProxyExpanded
                )

                SettingSectionHeader(
                    title: localeStore.t("extension"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    ExtensionNavRow(
                        title: localeStore.t("mcp_settings"),
                        subtitle: localeStore.t("mcp_settings_desc"),
                        icon: .code,
                        iconColor: theme.iconColors.indigo
                    ) {
                        router.navigate(to: .mcpSettings)
                    }
                    SettingRowDivider()
                    ExtensionNavRow(
                        title: localeStore.t("ocr_settings"),
                        subtitle: localeStore.t("language_module_settings"),
                        icon: .documentScanner,
                        iconColor: theme.iconColors.violet
                    ) {
                        router.navigate(to: .ocrSettings)
                    }
                    SettingRowDivider()
                    ExtensionNavRow(
                        title: localeStore.t("command_line"),
                        subtitle: localeStore.t("install_cli_tool_desc"),
                        icon: .terminal,
                        iconColor: theme.iconColors.green
                    ) {
                        router.navigate(to: .cliTool)
                    }
                    SettingRowDivider()
                    ExtensionNavRow(
                        title: localeStore.t("plugins"),
                        subtitle: localeStore.t("plugins_desc"),
                        icon: .extension,
                        iconColor: theme.iconColors.purple
                    ) {
                        router.navigate(to: .plugins)
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

private struct ExtensionNavRow: View {
    let title: String
    let subtitle: String
    let icon: CrossPasteIcon
    let iconColor: IconColorPair
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: icon, iconColor: iconColor)
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(1)
                    Text(subtitle)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(2)
                }
                Spacer(minLength: CrossPasteUISize.tiny)
                CrossPasteIconView(.chevronRight, size: 20)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 12)
            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
            .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}

// MARK: - Proxy Section (`ProxySection.kt`)

private struct ProxySectionCard: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var notificationStore: NotificationStore
    @Binding var isExpanded: Bool

    @Environment(\.crossPasteTheme) private var theme
    @State private var useManualProxy = false
    @State private var proxyProtocol = "HTTP"
    @State private var hostname = "127.0.0.1"
    @State private var port = "7890"
    @State private var isHeaderHovered = false

    var body: some View {
        SettingSectionCard {
            Button {
                withAnimation(.easeInOut(duration: 0.2)) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: CrossPasteUISize.medium) {
                    SettingIconBadge(icon: .deviceHub, iconColor: theme.iconColors.cyan)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(localeStore.t("proxy"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Text(localeStore.t("proxy_extension_network_requests"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineLimit(2)
                    }
                    Spacer(minLength: CrossPasteUISize.tiny)
                    CrossPasteIconView(.expandMore, size: 20)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .rotationEffect(.degrees(isExpanded ? 180 : 0))
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.vertical, 12)
                .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                .background(isHeaderHovered ? theme.onSurface.opacity(0.04) : Color.clear)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onHover { isHeaderHovered = $0 }

            if isExpanded {
                VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                    Rectangle()
                        .fill(theme.outlineVariant)
                        .frame(height: CrossPasteUISize.tiny5X)

                    VStack(alignment: .leading, spacing: CrossPasteUISize.tiny3X) {
                        proxyRadioRow(
                            label: localeStore.t("no_proxy"),
                            selected: !useManualProxy
                        ) {
                            useManualProxy = false
                            settingsStore.update(SettingsPatch(useManualProxy: false))
                        }

                        proxyRadioRow(
                            label: localeStore.t("manual_proxy_configuration"),
                            selected: useManualProxy
                        ) {
                            useManualProxy = true
                        }
                    }

                    if useManualProxy {
                        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                            CrossPasteAnimatedSegmentedControl(
                                items: ["HTTP", "SOCKS"],
                                selectedItem: proxyProtocol,
                                label: { $0 }
                            ) { selected in
                                proxyProtocol = selected
                            }

                            HStack(spacing: CrossPasteUISize.tiny) {
                                CrossPasteDialogTextField(
                                    label: "Host",
                                    placeholder: "127.0.0.1",
                                    text: $hostname
                                )
                                .frame(maxWidth: .infinity)

                                CrossPasteDialogTextField(
                                    label: "Port",
                                    placeholder: "7890",
                                    text: $port
                                )
                                .frame(width: 110)
                            }

                            Button {
                                saveManualProxy()
                            } label: {
                                Text(localeStore.t("save_proxy_settings"))
                                    .font(theme.font(size: 13, weight: .semibold))
                                    .foregroundStyle(theme.onPrimary)
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 10)
                                    .background(Capsule().fill(theme.primary))
                            }
                            .buttonStyle(.plain)
                        }
                        .padding(.leading, CrossPasteUISize.tiny)
                    }
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.medium)
            }
        }
        .onAppear {
            syncFromSnapshot(settingsStore.snapshot)
        }
        .onChange(of: settingsStore.snapshot) { _, next in
            syncFromSnapshot(next)
        }
    }

    private func syncFromSnapshot(_ snap: SettingsSnapshot) {
        useManualProxy = snap.useManualProxy
        proxyProtocol = snap.proxyType
        hostname = snap.proxyHost
        port = snap.proxyPort
    }

    private func saveManualProxy() {
        let trimmedHost = hostname.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedPort = port.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedHost.isEmpty,
              let portNum = Int(trimmedPort),
              (1 ... 65535).contains(portNum)
        else {
            notificationStore.pushLocal(
                title: localeStore.t("invalid_port"),
                messageType: .error,
                durationMs: 3_000
            )
            return
        }
        let ok = settingsStore.update(
            SettingsPatch(
                useManualProxy: true,
                proxyType: proxyProtocol,
                proxyHost: trimmedHost,
                proxyPort: trimmedPort
            )
        )
        if ok {
            notificationStore.pushLocal(
                title: localeStore.t("save_proxy_settings"),
                message: "\(proxyProtocol) \(trimmedHost):\(trimmedPort)",
                messageType: .success,
                durationMs: 2_500
            )
        }
    }

    private func proxyRadioRow(label: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: CrossPasteUISize.small2X) {
                ZStack {
                    Circle()
                        .stroke(selected ? theme.primary : theme.onSurfaceVariant, lineWidth: 2)
                        .frame(width: 18, height: 18)
                    if selected {
                        Circle()
                            .fill(theme.primary)
                            .frame(width: 10, height: 10)
                    }
                }
                Text(label)
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                Spacer(minLength: 0)
            }
            .padding(CrossPasteUISize.tiny)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

// MARK: - OCR Settings (`OCRContentView.kt`, Apple Vision native on macOS)

public struct OCRSettingsView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore

    @Environment(\.crossPasteTheme) private var theme

    public init(localeStore: LocaleStore, settingsStore: SettingsStore) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
    }

    private var supportedVisionCodes: Set<String> {
        OCRLanguageCatalog.supportedVisionLanguages()
    }

    private var loadedLanguages: [OCRLanguageOption] {
        OCRLanguageCatalog.loadedOptions(for: settingsStore.snapshot.ocrLanguage)
    }

    private var unsupportedLoadedLanguages: [OCRLanguageOption] {
        OCRLanguageCatalog.unsupportedLoadedOptions(
            for: settingsStore.snapshot.ocrLanguage,
            supportedVisionCodes: supportedVisionCodes
        )
    }

    private var hasAnySupportedLoadedLanguage: Bool {
        loadedLanguages.contains {
            OCRLanguageCatalog.isSupported($0, supportedVisionCodes: supportedVisionCodes)
        }
    }

    private var notLoadedLanguages: [OCRLanguageOption] {
        let loadedIds = Set(loadedLanguages.map(\.id))
        return OCRLanguageCatalog.allLanguages.filter { !loadedIds.contains($0.id) }
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                if !unsupportedLoadedLanguages.isEmpty {
                    let names = unsupportedLoadedLanguages.map(\.displayName).joined(separator: ", ")
                    infoBanner(
                        title: "\(names): \(localeStore.t("unavailable"))",
                        isWarning: true
                    )
                }

                if !hasAnySupportedLoadedLanguage {
                    infoBanner(
                        title: localeStore.t("ocr_no_language_loaded"),
                        isWarning: true
                    )
                } else {
                    infoBanner(
                        title: localeStore.t("ocr_language_module_order_notice"),
                        isWarning: false
                    )
                }

                if !loadedLanguages.isEmpty {
                    SettingSectionHeader(
                        title: localeStore.t("language_module_loaded"),
                        topPadding: CrossPasteUISize.medium
                    )

                    SettingSectionCard {
                        ForEach(Array(loadedLanguages.enumerated()), id: \.element.id) { index, lang in
                            if index > 0 {
                                SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                            }
                            loadedLanguageRow(
                                index: index,
                                lang: lang,
                                total: loadedLanguages.count,
                                supported: OCRLanguageCatalog.isSupported(
                                    lang,
                                    supportedVisionCodes: supportedVisionCodes
                                )
                            )
                        }
                    }
                }

                if !notLoadedLanguages.isEmpty {
                    SettingSectionHeader(
                        title: localeStore.t("language_module_not_loaded"),
                        topPadding: loadedLanguages.isEmpty ? 0 : CrossPasteUISize.medium
                    )

                    SettingSectionCard {
                        ForEach(Array(notLoadedLanguages.enumerated()), id: \.element.id) { index, lang in
                            if index > 0 {
                                SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                            }
                            availableLanguageRow(
                                lang,
                                supported: OCRLanguageCatalog.isSupported(
                                    lang,
                                    supportedVisionCodes: supportedVisionCodes
                                )
                            )
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }

    private func loadedLanguageRow(
        index: Int,
        lang: OCRLanguageOption,
        total: Int,
        supported: Bool
    ) -> some View {
        HStack(spacing: CrossPasteUISize.small2X) {
            Text("\(index + 1)")
                .font(theme.font(size: 13, weight: .medium))
                .foregroundStyle(theme.onSurfaceVariant)
                .frame(width: 18, alignment: .leading)

            Text(lang.displayName)
                .font(theme.font(size: 14, weight: .medium))
                .foregroundStyle(supported ? theme.onSurface : theme.onSurfaceVariant)

            if !supported {
                Text(localeStore.t("unavailable"))
                    .font(theme.font(size: 11, weight: .medium))
                    .foregroundStyle(theme.warningColor)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 2)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(theme.warningContainer)
                    )
            }

            Spacer(minLength: CrossPasteUISize.tiny)

            if total > 1 {
                HStack(spacing: 4) {
                    Button {
                        moveLanguage(from: index, to: index - 1)
                    } label: {
                        CrossPasteIconView(.keyboardArrowUp, size: 16)
                            .foregroundStyle(index > 0 ? theme.onSurfaceVariant : theme.onSurfaceVariant.opacity(0.3))
                            .frame(width: 24, height: 24)
                    }
                    .buttonStyle(.plain)
                    .disabled(index == 0)

                    Button {
                        moveLanguage(from: index, to: index + 1)
                    } label: {
                        CrossPasteIconView(.keyboardArrowDown, size: 16)
                            .foregroundStyle(index < total - 1 ? theme.onSurfaceVariant : theme.onSurfaceVariant.opacity(0.3))
                            .frame(width: 24, height: 24)
                    }
                    .buttonStyle(.plain)
                    .disabled(index >= total - 1)
                }
            }

            ocrActionPill(
                title: localeStore.t("remove"),
                background: theme.error.opacity(0.18),
                foreground: theme.error
            ) {
                removeLanguage(lang.id)
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
        .frame(minHeight: 48)
    }

    private func availableLanguageRow(_ lang: OCRLanguageOption, supported: Bool) -> some View {
        HStack(spacing: CrossPasteUISize.small2X) {
            Text(lang.displayName)
                .font(theme.font(size: 14, weight: .medium))
                .foregroundStyle(supported ? theme.onSurface : theme.onSurfaceVariant.opacity(0.6))

            Spacer(minLength: CrossPasteUISize.tiny)

            if supported {
                ocrActionPill(
                    title: localeStore.t("load"),
                    background: theme.primaryContainer,
                    foreground: theme.onPrimaryContainer
                ) {
                    addLanguage(lang.id)
                }
            } else {
                Text(localeStore.t("unavailable"))
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant.opacity(0.7))
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
        .frame(minHeight: 48)
    }

    private func ocrActionPill(
        title: String,
        background: Color,
        foreground: Color,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(title)
                .font(theme.font(size: 12, weight: .medium))
                .foregroundStyle(foreground)
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .background(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(background)
                )
        }
        .buttonStyle(.plain)
    }

    private func infoBanner(title: String, isWarning: Bool) -> some View {
        HStack(alignment: .top, spacing: CrossPasteUISize.small2X) {
            CrossPasteIconView(isWarning ? .warningFilled : .infoFilled, size: 16)
                .foregroundStyle(isWarning ? theme.warningColor : theme.infoColor)
                .padding(.top, 1)
            Text(title)
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.onSurface)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(CrossPasteUISize.small2X)
        .background(isWarning ? theme.warningContainer : theme.infoContainer)
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    private func addLanguage(_ id: String) {
        var codes = OCRLanguageCatalog.splitConfig(settingsStore.snapshot.ocrLanguage)
        guard !codes.contains(id) else { return }
        codes.append(id)
        settingsStore.update(SettingsPatch(ocrLanguage: OCRLanguageCatalog.joinConfig(codes)))
    }

    private func removeLanguage(_ id: String) {
        let codes = OCRLanguageCatalog.splitConfig(settingsStore.snapshot.ocrLanguage).filter { $0 != id }
        settingsStore.update(SettingsPatch(ocrLanguage: OCRLanguageCatalog.joinConfig(codes)))
    }

    private func moveLanguage(from: Int, to: Int) {
        var codes = OCRLanguageCatalog.splitConfig(settingsStore.snapshot.ocrLanguage)
        guard from >= 0, from < codes.count, to >= 0, to < codes.count, from != to else { return }
        let moved = codes.remove(at: from)
        codes.insert(moved, at: to)
        settingsStore.update(SettingsPatch(ocrLanguage: OCRLanguageCatalog.joinConfig(codes)))
    }
}

// MARK: - CLI Tool Sub-Page (`CliToolContentView.kt` + `CliToolSettingView.kt`)

public struct CliToolView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var status: CliToolStatus = CliToolStatus(
        state: .probing,
        commandName: "crosspaste",
        binaryPath: nil,
        linkPath: "/usr/local/bin/crosspaste",
        shells: []
    )
    @State private var isInstalling = false
    @State private var isProbingShells = true

    public init(localeStore: LocaleStore, notificationStore: NotificationStore) {
        self.localeStore = localeStore
        self.notificationStore = notificationStore
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .terminal, iconColor: theme.iconColors.green)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(localeStore.t(titleKey(for: status.state)))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                            Text(localeStore.t(subtitleKey(for: status.state)))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        Spacer(minLength: CrossPasteUISize.tiny)
                        trailingStatusControl
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("executable_path"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    VStack(alignment: .leading, spacing: 0) {
                        if let path = status.binaryPath {
                            Text(path)
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                        } else if status.state == .probing {
                            Text("…")
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(theme.onSurfaceVariant)
                        } else {
                            Text(localeStore.t("cli_binary_missing"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.error)
                        }
                    }
                    .padding(CrossPasteUISize.medium)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                SettingSectionHeader(
                    title: localeStore.t("shell_availability"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    if isProbingShells && status.shells.isEmpty {
                        shellRow(shell: "…", resolvedPath: nil, available: false, statusText: "")
                    } else {
                        ForEach(Array(status.shells.enumerated()), id: \.element.shell) { index, shell in
                            if index > 0 {
                                SettingRowDivider()
                            }
                            shellRow(
                                shell: shell.shell,
                                resolvedPath: shell.resolvedPath,
                                available: shell.available,
                                statusText: localeStore.t(shell.available ? "available" : "unavailable")
                            )
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            refreshStatus()
        }
    }

    @ViewBuilder
    private var trailingStatusControl: some View {
        switch status.state {
        case .installed:
            Text(localeStore.t("cli_tool_installed"))
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
        case .notInstalled, .needsRepair:
            let actionKey = status.state == .needsRepair ? "repair" : "install"
            Button {
                performInstall()
            } label: {
                Text(localeStore.t(isInstalling ? "installing" : actionKey))
                    .font(theme.font(size: 13, weight: .semibold))
                    .foregroundStyle(isInstalling ? theme.onSurfaceVariant : theme.primary)
            }
            .buttonStyle(.plain)
            .disabled(isInstalling)
        case .binaryMissing:
            Text(localeStore.t("cli_binary_missing"))
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.error)
        case .translocated, .conflict, .externallyManaged, .probing:
            EmptyView()
        }
    }

    private func shellRow(
        shell: String,
        resolvedPath: String?,
        available: Bool,
        statusText: String
    ) -> some View {
        HStack(spacing: CrossPasteUISize.medium) {
            VStack(alignment: .leading, spacing: 2) {
                Text(shell)
                    .font(.system(size: 13, design: .monospaced))
                    .foregroundStyle(theme.onSurface)
                if let resolvedPath, !resolvedPath.isEmpty {
                    Text(resolvedPath)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            if !statusText.isEmpty {
                Text(statusText)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(available ? theme.primary : theme.error)
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
        .frame(minHeight: 44)
    }

    private func titleKey(for state: CliSymlinkState) -> String {
        switch state {
        case .probing, .binaryMissing, .externallyManaged:
            return "command_line"
        case .installed, .notInstalled, .needsRepair, .translocated, .conflict:
            return "install_cli_tool"
        }
    }

    private func subtitleKey(for state: CliSymlinkState) -> String {
        switch state {
        case .translocated:
            return "cli_tool_translocated_desc"
        case .conflict:
            return "cli_tool_conflict_desc"
        case .externallyManaged:
            return "cli_tool_external_desc"
        case .binaryMissing:
            #if DEBUG
            return "cli_binary_missing_dev_desc"
            #else
            return "cli_binary_missing_desc"
            #endif
        case .notInstalled, .needsRepair, .installed, .probing:
            return "install_cli_tool_desc"
        }
    }

    private func refreshStatus() {
        isProbingShells = true
        DispatchQueue.global(qos: .userInitiated).async {
            let next = inspectCliTool(probeShells: true)
            Task { @MainActor in
                status = next
                isProbingShells = false
            }
        }
    }

    private func performInstall() {
        guard !isInstalling else { return }
        isInstalling = true
        DispatchQueue.global(qos: .userInitiated).async {
            let result = installCliTool()
            let refreshed = inspectCliTool(probeShells: true)
            Task { @MainActor in
                isInstalling = false
                status = refreshed
                switch result {
                case .success:
                    notificationStore.pushLocal(
                        title: localeStore.t("cli_tool_installed"),
                        message: refreshed.linkPath,
                        messageType: .success,
                        durationMs: 3_000
                    )
                case .cancelled:
                    break
                case .failure:
                    notificationStore.pushLocal(
                        title: localeStore.t("install_cli_tool_failed"),
                        messageType: .error,
                        durationMs: 4_000
                    )
                }
            }
        }
    }
}

// MARK: - MCP & Plugins Extension Sub-Pages

public struct McpExtensionView: View {
    @ObservedObject public var localeStore: LocaleStore
    @Environment(\.crossPasteTheme) private var theme

    public init(localeStore: LocaleStore) {
        self.localeStore = localeStore
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .code, iconColor: theme.iconColors.indigo)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(localeStore.t("mcp_settings"))
                                .font(theme.font(size: 14, weight: .medium))
                                .foregroundStyle(theme.onSurface)
                            Text(localeStore.t("mcp_settings_desc"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(CrossPasteUISize.medium)
                }

                HStack(alignment: .top, spacing: CrossPasteUISize.small2X) {
                    CrossPasteIconView(.infoFilled, size: 16)
                        .foregroundStyle(theme.infoColor)
                        .padding(.top, 1)
                    Text("Built-in MCP server support for the native desktop rewrite is scheduled for a follow-up release.")
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .padding(CrossPasteUISize.small2X)
                .background(theme.infoContainer)
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

public struct PluginsExtensionView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var pluginsDir: String = ""

    public init(localeStore: LocaleStore, settingsStore: SettingsStore) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    Button {
                        if !pluginsDir.isEmpty {
                            NSWorkspace.shared.open(URL(fileURLWithPath: pluginsDir))
                        }
                    } label: {
                        HStack(spacing: CrossPasteUISize.medium) {
                            SettingIconBadge(icon: .folder, iconColor: theme.iconColors.amber)
                            VStack(alignment: .leading, spacing: 3) {
                                Text(localeStore.t("plugin_directory"))
                                    .font(theme.font(size: 14, weight: .regular))
                                    .foregroundStyle(theme.onSurface)
                                Text(pluginsDir.isEmpty ? "—" : pluginsDir)
                                    .font(theme.font(size: 12, weight: .regular))
                                    .foregroundStyle(theme.onSurfaceVariant)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                            Spacer(minLength: CrossPasteUISize.tiny)
                            CrossPasteIconView(.chevronRight, size: 20)
                                .foregroundStyle(theme.onSurfaceVariant)
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .padding(.vertical, 12)
                        .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }

                SettingSectionHeader(
                    title: localeStore.t("installed_plugins"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    Text(localeStore.t("no_plugins_found"))
                        .font(theme.font(size: 13, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(CrossPasteUISize.medium)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            pluginsDir = settingsStore.pluginsDirectory() ?? ""
        }
    }
}
