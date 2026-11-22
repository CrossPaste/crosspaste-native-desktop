import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Shared Setting Building Blocks (Kotlin `Settings.kt` parity)

private struct SettingSectionHeader: View {
    let title: String
    var topPadding: CGFloat = 0

    var body: some View {
        HStack {
            Text(title)
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(.secondary)
            Spacer()
        }
        .padding(.top, topPadding)
        .padding(.horizontal, 4)
        .padding(.bottom, 6)
    }
}

private struct SettingSectionCard<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) {
            content
        }
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color(nsColor: .textBackgroundColor).opacity(0.75))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .stroke(Color(nsColor: .separatorColor).opacity(0.6), lineWidth: 0.5)
        )
    }
}

private struct SettingRowDivider: View {
    var leadingInset: CGFloat = 48

    var body: some View {
        Divider()
            .padding(.leading, leadingInset)
    }
}

private struct SettingIconBadge: View {
    let icon: CrossPasteIcon
    let color: Color

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 7, style: .continuous)
                .fill(color.opacity(0.14))
                .frame(width: 28, height: 28)
            CrossPasteIconView(icon, size: 16)
                .foregroundStyle(color)
        }
    }
}

private struct SettingNavRow: View {
    let title: String
    var subtitle: String? = nil
    var icon: CrossPasteIcon? = nil
    var iconColor: Color = .accentColor
    let action: () -> Void

    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                if let icon {
                    SettingIconBadge(icon: icon, color: iconColor)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.system(size: 13.5, weight: .medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    if let subtitle, !subtitle.isEmpty {
                        Text(subtitle)
                            .font(.system(size: 11.5))
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                }
                Spacer(minLength: 8)
                CrossPasteIconView(.chevronRight, size: 16)
                    .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(minHeight: 44)
            .background(isHovered ? Color.primary.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}

private struct SettingSwitchRow: View {
    let title: String
    var subtitle: String? = nil
    var icon: CrossPasteIcon? = nil
    var iconColor: Color = .accentColor
    let isOn: Bool
    let onChange: (Bool) -> Void

    var body: some View {
        HStack(spacing: 12) {
            if let icon {
                SettingIconBadge(icon: icon, color: iconColor)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(.primary)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            Toggle(
                "",
                isOn: Binding(
                    get: { isOn },
                    set: { onChange($0) }
                )
            )
            .labelsHidden()
            .toggleStyle(.switch)
            .controlSize(.small)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(minHeight: 44)
    }
}

private struct SettingNumberRow: View {
    let title: String
    var subtitle: String? = nil
    let value: Int
    let range: ClosedRange<Int>
    let step: Int
    let unitSuffix: String
    let onChange: (Int) -> Void

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(.primary)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            HStack(spacing: 6) {
                Text("\(value)\(unitSuffix)")
                    .font(.system(size: 13, weight: .medium).monospacedDigit())
                    .foregroundStyle(.secondary)
                Stepper(
                    "",
                    value: Binding(
                        get: { value },
                        set: { onChange($0) }
                    ),
                    in: range,
                    step: step
                )
                .labelsHidden()
                .controlSize(.small)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(minHeight: 44)
    }
}

// MARK: - Settings Root (`SettingsContentView.kt` + `MainSettingsContentView.kt` + `ClipboardSettingsEntryView.kt`)

struct SettingsRootView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: 8) {
                SettingSectionHeader(title: localeStore.t("general"))

                SettingSectionCard {
                    languageRow
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("appearance_settings"),
                        subtitle: localeStore.t("appearance_settings_desc"),
                        icon: .palette,
                        iconColor: Color(nsColor: .systemPurple)
                    ) {
                        router.navigate(to: .appearanceSettings)
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("launch_at_startup"),
                        icon: .rocketLaunch,
                        iconColor: Color(nsColor: .systemPink),
                        isOn: settingsStore.snapshot.enableAutoStartUp
                    ) { enabled in
                        settingsStore.update(SettingsPatch(enableAutoStartUp: enabled))
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("about"),
                        subtitle: "v\(settingsStore.snapshot.appVersion)",
                        icon: .info,
                        iconColor: Color(nsColor: .systemBlue)
                    ) {
                        router.navigate(to: .about)
                    }
                }

                SettingSectionHeader(title: localeStore.t("pasteboard"), topPadding: 12)

                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("pasteboard_settings"),
                        subtitle: localeStore.t("pasteboard_settings_desc"),
                        icon: .contentPaste,
                        iconColor: Color(nsColor: .systemIndigo)
                    ) {
                        router.navigate(to: .pasteboardSettings)
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("network_settings"),
                        subtitle: localeStore.t("network_settings_desc"),
                        icon: .sync,
                        iconColor: Color(nsColor: .systemGreen)
                    ) {
                        router.navigate(to: .networkSettings)
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("storage_settings"),
                        subtitle: localeStore.t("storage_settings_desc"),
                        icon: .storage,
                        iconColor: Color(nsColor: .systemOrange)
                    ) {
                        router.navigate(to: .storageSettings)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 20)
        }
    }

    private var languageRow: some View {
        HStack(spacing: 12) {
            SettingIconBadge(icon: .language, color: Color(nsColor: .systemBlue))

            Text(localeStore.t("language"))
                .font(.system(size: 13.5, weight: .medium))
                .foregroundStyle(.primary)

            Spacer(minLength: 8)

            Picker(
                "",
                selection: Binding(
                    get: { localeStore.snapshot.locale },
                    set: { nextLocale in
                        _ = try? localeStore.setLocale(nextLocale)
                    }
                )
            ) {
                ForEach(localeStore.supportedLocales, id: \.code) { info in
                    Text(info.displayName).tag(info.code)
                }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .frame(maxWidth: 180)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(minHeight: 44)
    }
}

// MARK: - Appearance (`AppearanceSettingsContentView.kt` + `ThemeSettingItem.kt`)

struct AppearanceSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    let onPreviewSearchWindowHeight: (CGFloat) -> Void
    let onEndSearchWindowHeightPreview: () -> Void

    @State private var sliderHeight: Double = Double(SearchWindowMetrics.defaultHeight)
    @State private var previewHideTask: Task<Void, Never>?

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: 8) {
                SettingSectionCard {
                    HStack(spacing: 12) {
                        SettingIconBadge(icon: .palette, color: Color(nsColor: .systemPurple))
                        Text(localeStore.t("theme"))
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(.primary)
                        Spacer(minLength: 8)
                        ThemeModeSlider(selectedMode: settingsStore.snapshot.themeMode) { mode in
                            settingsStore.update(SettingsPatch(themeMode: mode))
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .frame(minHeight: 44)
                }

                SettingSectionHeader(title: localeStore.t("search_window"), topPadding: 12)

                SettingSectionCard {
                    HStack(spacing: 12) {
                        SettingIconBadge(icon: .height, color: Color(nsColor: .systemBlue))
                        Text(localeStore.t("search_window_height"))
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(.primary)
                        Spacer(minLength: 8)
                        Slider(
                            value: $sliderHeight,
                            in: Double(SearchWindowMetrics.minHeight)...Double(SearchWindowMetrics.maxHeight),
                            step: 1,
                            onEditingChanged: { isEditing in
                                if !isEditing {
                                    let committed = UInt32(sliderHeight.rounded())
                                    settingsStore.update(SettingsPatch(searchWindowHeight: committed))
                                    schedulePreviewHide()
                                }
                            }
                        )
                        .frame(width: 128)
                        .onChange(of: sliderHeight) { _, newValue in
                            let rounded = CGFloat(newValue.rounded())
                            if Int(rounded) != Int(settingsStore.snapshot.searchWindowHeight) {
                                onPreviewSearchWindowHeight(rounded)
                                schedulePreviewHide()
                            }
                        }
                        Text("\(Int(sliderHeight.rounded()))")
                            .font(.system(size: 13).monospacedDigit())
                            .foregroundStyle(.secondary)
                            .frame(width: 34, alignment: .trailing)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .frame(minHeight: 44)
                }

                SettingSectionHeader(title: localeStore.t("paste_panel"), topPadding: 12)

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("show_paste_panel_button"),
                        subtitle: localeStore.t("show_paste_panel_button_description"),
                        icon: .smartButton,
                        iconColor: Color(nsColor: .systemIndigo),
                        isOn: settingsStore.snapshot.showPastePanelButton
                    ) { shown in
                        settingsStore.update(SettingsPatch(showPastePanelButton: shown))
                    }
                    SettingRowDivider()
                    HStack(spacing: 12) {
                        SettingIconBadge(icon: .photoSizeSelectSmall, color: Color(nsColor: .systemOrange))
                        Text(localeStore.t("paste_panel_button_size"))
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(.primary)
                        Spacer(minLength: 8)
                        Picker(
                            "",
                            selection: Binding(
                                get: { settingsStore.snapshot.pastePanelButtonSize },
                                set: { size in
                                    settingsStore.update(SettingsPatch(pastePanelButtonSize: size))
                                }
                            )
                        ) {
                            Text(localeStore.t("paste_panel_button_size_normal"))
                                .tag(PastePanelButtonSize.normal)
                            Text(localeStore.t("paste_panel_button_size_small"))
                                .tag(PastePanelButtonSize.small)
                        }
                        .labelsHidden()
                        .pickerStyle(.segmented)
                        .frame(width: 150)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .frame(minHeight: 44)
                }

                SettingSectionHeader(title: localeStore.t("dock"), topPadding: 12)

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("show_dock_icon"),
                        subtitle: localeStore.t("show_dock_icon_description"),
                        icon: .dock,
                        iconColor: Color(nsColor: .systemTeal),
                        isOn: settingsStore.snapshot.showDockIcon
                    ) { showDock in
                        settingsStore.update(SettingsPatch(showDockIcon: showDock))
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 20)
        }
        .onAppear {
            sliderHeight = Double(settingsStore.snapshot.searchWindowHeight)
        }
        .onChange(of: settingsStore.snapshot.searchWindowHeight) { _, newHeight in
            sliderHeight = Double(newHeight)
        }
        .onDisappear {
            previewHideTask?.cancel()
            previewHideTask = nil
            onEndSearchWindowHeightPreview()
        }
    }

    private func schedulePreviewHide() {
        previewHideTask?.cancel()
        previewHideTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 3_000_000_000)
            guard !Task.isCancelled else { return }
            onEndSearchWindowHeightPreview()
        }
    }
}

/// Three-position pill slider (Light / System / Dark) matching Kotlin `ThemeSettingItem.kt`.
private struct ThemeModeSlider: View {
    let selectedMode: ThemeMode
    let onSelect: (ThemeMode) -> Void

    private let modes: [(ThemeMode, CrossPasteIcon)] = [
        (.light, .lightMode),
        (.system, .routine),
        (.dark, .darkMode),
    ]

    var body: some View {
        HStack(spacing: 2) {
            ForEach(modes, id: \.0) { mode, icon in
                let isSelected = mode == selectedMode
                Button {
                    onSelect(mode)
                } label: {
                    CrossPasteIconView(icon, size: 17)
                        .foregroundStyle(isSelected ? Color.white : Color.secondary)
                        .frame(width: 44, height: 28)
                        .background(
                            Capsule()
                                .fill(isSelected ? Color.accentColor : Color.clear)
                        )
                        .contentShape(Capsule())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(2)
        .background(
            Capsule()
                .fill(Color.primary.opacity(0.08))
        )
    }
}

// MARK: - Pasteboard / Recording (`PasteboardSettingsContentView.kt`)

struct PasteboardSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore

    var body: some View {
        let s = settingsStore.snapshot
        ScrollView(.vertical) {
            VStack(spacing: 8) {
                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("enable_pasteboard_listening"),
                        isOn: s.enablePasteboardListening
                    ) { v in
                        settingsStore.update(SettingsPatch(enablePasteboardListening: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_skip_pre_launch_pasteboard_content"),
                        isOn: s.enableSkipPreLaunchPasteboardContent
                    ) { v in
                        settingsStore.update(SettingsPatch(enableSkipPreLaunchPasteboardContent: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("paste_primary_type_only"),
                        isOn: s.pastePrimaryTypeOnly
                    ) { v in
                        settingsStore.update(SettingsPatch(pastePrimaryTypeOnly: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_url_preview"),
                        isOn: s.enableUrlPreview
                    ) { v in
                        settingsStore.update(SettingsPatch(enableUrlPreview: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_sound_effect"),
                        isOn: s.enableSoundEffect
                    ) { v in
                        settingsStore.update(SettingsPatch(enableSoundEffect: v))
                    }
                }

                SettingSectionCard {
                    SettingNumberRow(
                        title: localeStore.t("max_non_file_paste_size"),
                        value: Int(s.maxNonFilePasteSizeMib),
                        range: 1...512,
                        step: 1,
                        unitSuffix: " MB"
                    ) { v in
                        settingsStore.update(SettingsPatch(maxNonFilePasteSizeMib: Int64(v)))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingNumberRow(
                        title: localeStore.t("max_backup_file_size"),
                        value: Int(s.maxBackupFileSizeMib),
                        range: 1...2048,
                        step: 4,
                        unitSuffix: " MB"
                    ) { v in
                        settingsStore.update(SettingsPatch(maxBackupFileSizeMib: Int64(v)))
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 20)
        }
    }
}

// MARK: - Network / Sync (`NetworkSettingsContentView.kt`)

struct NetworkSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore

    var body: some View {
        let s = settingsStore.snapshot
        ScrollView(.vertical) {
            VStack(spacing: 8) {
                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("enable_discovery"),
                        isOn: s.enableDiscovery
                    ) { v in
                        settingsStore.update(SettingsPatch(enableDiscovery: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_encrypt_sync"),
                        isOn: s.enableEncryptSync
                    ) { v in
                        settingsStore.update(SettingsPatch(enableEncryptSync: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_clipboard_relay"),
                        isOn: s.enableClipboardRelay
                    ) { v in
                        settingsStore.update(SettingsPatch(enableClipboardRelay: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_auto_paste_pull"),
                        isOn: s.enableAutoPastePull
                    ) { v in
                        settingsStore.update(SettingsPatch(enableAutoPastePull: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_auto_pull_write_clipboard"),
                        isOn: s.enableAutoPullWriteClipboard
                    ) { v in
                        settingsStore.update(SettingsPatch(enableAutoPullWriteClipboard: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_remote_show_pairing_code"),
                        isOn: s.enableRemoteShowPairingCode
                    ) { v in
                        settingsStore.update(SettingsPatch(enableRemoteShowPairingCode: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingNumberRow(
                        title: localeStore.t("port"),
                        value: Int(s.port),
                        range: 1024...65535,
                        step: 1,
                        unitSuffix: ""
                    ) { v in
                        settingsStore.update(SettingsPatch(port: UInt16(v)))
                    }
                }

                SettingSectionHeader(title: localeStore.t("sync_content_types"), topPadding: 12)

                SettingSectionCard {
                    SettingSwitchRow(title: localeStore.t("text"), isOn: s.enableSyncText) { v in
                        settingsStore.update(SettingsPatch(enableSyncText: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(title: localeStore.t("link"), isOn: s.enableSyncUrl) { v in
                        settingsStore.update(SettingsPatch(enableSyncUrl: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(title: localeStore.t("html"), isOn: s.enableSyncHtml) { v in
                        settingsStore.update(SettingsPatch(enableSyncHtml: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(title: localeStore.t("rtf"), isOn: s.enableSyncRtf) { v in
                        settingsStore.update(SettingsPatch(enableSyncRtf: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(title: localeStore.t("image"), isOn: s.enableSyncImage) { v in
                        settingsStore.update(SettingsPatch(enableSyncImage: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(title: localeStore.t("file"), isOn: s.enableSyncFile) { v in
                        settingsStore.update(SettingsPatch(enableSyncFile: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(title: localeStore.t("color"), isOn: s.enableSyncColor) { v in
                        settingsStore.update(SettingsPatch(enableSyncColor: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enabled_sync_file_size_limit"),
                        isOn: s.enabledSyncFileSizeLimit
                    ) { v in
                        settingsStore.update(SettingsPatch(enabledSyncFileSizeLimit: v))
                    }
                    if s.enabledSyncFileSizeLimit {
                        SettingRowDivider(leadingInset: 12)
                        SettingNumberRow(
                            title: localeStore.t("max_sync_file_size"),
                            value: Int(s.maxSyncFileSizeMib),
                            range: 1...4096,
                            step: 16,
                            unitSuffix: " MB"
                        ) { v in
                            settingsStore.update(SettingsPatch(maxSyncFileSizeMib: Int64(v)))
                        }
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 20)
        }
    }
}

// MARK: - Storage (`StorageSettingsContentView.kt`)

struct StorageSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore

    var body: some View {
        let s = settingsStore.snapshot
        ScrollView(.vertical) {
            VStack(spacing: 8) {
                SettingSectionCard {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(localeStore.t("storage_path"))
                            .font(.system(size: 13.5, weight: .medium))
                        Text(s.effectiveStoragePath.isEmpty ? "Default" : s.effectiveStoragePath)
                            .font(.system(size: 11.5).monospaced())
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .lineLimit(3)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                }

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("enable_expiration_cleanup"),
                        isOn: s.enableExpirationCleanup
                    ) { v in
                        settingsStore.update(SettingsPatch(enableExpirationCleanup: v))
                    }
                    SettingRowDivider(leadingInset: 12)
                    SettingSwitchRow(
                        title: localeStore.t("enable_threshold_cleanup"),
                        isOn: s.enableThresholdCleanup
                    ) { v in
                        settingsStore.update(SettingsPatch(enableThresholdCleanup: v))
                    }
                    if s.enableThresholdCleanup {
                        SettingRowDivider(leadingInset: 12)
                        SettingNumberRow(
                            title: localeStore.t("max_storage"),
                            value: Int(s.maxStorageMib),
                            range: 128...65536,
                            step: 128,
                            unitSuffix: " MB"
                        ) { v in
                            settingsStore.update(SettingsPatch(maxStorageMib: Int64(v)))
                        }
                        SettingRowDivider(leadingInset: 12)
                        SettingNumberRow(
                            title: localeStore.t("cleanup_percentage"),
                            value: Int(s.cleanupPercentage),
                            range: 5...90,
                            step: 5,
                            unitSuffix: "%"
                        ) { v in
                            settingsStore.update(SettingsPatch(cleanupPercentage: Int32(v)))
                        }
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 20)
        }
    }
}

// MARK: - Shortcuts (`ShortcutKeysContentView.kt`)

struct ShortcutKeysView: View {
    @ObservedObject var localeStore: LocaleStore
    @State private var isTrusted: Bool = AXIsProcessTrusted()

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: 8) {
                if !isTrusted {
                    HStack(spacing: 10) {
                        CrossPasteIconView(.accessibility, size: 20)
                            .foregroundStyle(Color(nsColor: .systemOrange))
                        VStack(alignment: .leading, spacing: 2) {
                            Text(localeStore.t("accessibility_permission_btn"))
                                .font(.system(size: 13, weight: .semibold))
                            Text("Grant Accessibility permission for automatic paste and global shortcuts.")
                                .font(.system(size: 11.5))
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button(localeStore.t("open_settings")) {
                            PasteActionController.openAccessibilitySettings()
                        }
                        .controlSize(.small)
                    }
                    .padding(12)
                    .background(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .fill(Color(nsColor: .systemOrange).opacity(0.12))
                    )
                }

                SettingSectionHeader(title: localeStore.t("paste_action"))
                SettingSectionCard {
                    shortcutRow("paste_plain_text", shortcut: nil)
                    SettingRowDivider(leadingInset: 12)
                    shortcutRow("paste_primary_type", shortcut: nil)
                    SettingRowDivider(leadingInset: 12)
                    shortcutRow("paste_local_last", shortcut: nil)
                    SettingRowDivider(leadingInset: 12)
                    shortcutRow("paste_remote_last", shortcut: nil)
                }

                SettingSectionHeader(title: localeStore.t("toggle_window"), topPadding: 12)
                SettingSectionCard {
                    shortcutRow("show_main", shortcut: nil)
                    SettingRowDivider(leadingInset: 12)
                    shortcutRow("show_search", shortcut: GlobalHotKeyManager.defaultDisplayString)
                    SettingRowDivider(leadingInset: 12)
                    shortcutRow("show_paste_panel", shortcut: nil)
                    SettingRowDivider(leadingInset: 12)
                    shortcutRow("hide_window", shortcut: nil)
                }

                SettingSectionHeader(title: localeStore.t("quick_action"), topPadding: 12)
                SettingSectionCard {
                    shortcutRow("toggle_pasteboard_monitoring", shortcut: nil)
                    SettingRowDivider(leadingInset: 12)
                    shortcutRow("toggle_encrypt", shortcut: nil)
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 20)
        }
        .onAppear {
            isTrusted = AXIsProcessTrusted()
        }
    }

    private func shortcutRow(_ key: String, shortcut: String?) -> some View {
        HStack {
            Text(localeStore.t(key))
                .font(.system(size: 13.5, weight: .medium))
                .foregroundStyle(.primary)
            Spacer()
            if let shortcut {
                Text(shortcut)
                    .font(.system(size: 12, weight: .medium).monospaced())
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(
                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                            .fill(Color.primary.opacity(0.08))
                    )
            } else {
                Text(localeStore.t("unassigned"))
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(minHeight: 40)
    }
}

// MARK: - About (`AboutContentView.kt`)

struct AboutSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: 0) {
                // Brand Section
                VStack(spacing: 0) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 18, style: .continuous)
                            .fill(Color.accentColor)
                            .frame(width: 72, height: 72)
                        CrossPasteIconView(.appLogo, size: 52)
                    }
                    .onTapGesture(count: 5) {
                        settingsStore.update(
                            SettingsPatch(enableDebugMode: !settingsStore.snapshot.enableDebugMode)
                        )
                    }

                    Text(settingsStore.snapshot.enableDebugMode ? "CrossPaste [Debug]" : "CrossPaste")
                        .font(.system(size: 22, weight: .bold))
                        .padding(.top, 14)

                    Text("Version \(settingsStore.snapshot.appVersion)")
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                        .padding(.top, 4)

                    HStack(spacing: 16) {
                        socialButton(icon: .code, url: "https://github.com/CrossPaste")
                        socialButton(icon: .brandX, url: "https://x.com/CrossPaste")
                        socialButton(icon: .language, url: "https://crosspaste.com")
                    }
                    .padding(.top, 16)
                }
                .padding(.vertical, 24)

                // Resources Section
                SettingSectionHeader(title: localeStore.t("resources"))
                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("official_website"),
                        subtitle: localeStore.t("official_website_desc"),
                        icon: .language,
                        iconColor: Color(nsColor: .systemBlue)
                    ) {
                        openURL("https://crosspaste.com")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("getting_started"),
                        subtitle: localeStore.t("getting_started_desc"),
                        icon: .school,
                        iconColor: Color(nsColor: .systemGreen)
                    ) {
                        openURL("https://crosspaste.com/tutorial/pasteboard")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("change_log"),
                        subtitle: localeStore.t("change_log_desc"),
                        icon: .autoAwesome,
                        iconColor: Color(nsColor: .systemPurple)
                    ) {
                        router.navigateAndClearStack(to: .changeLog)
                    }
                }

                // Support Section
                SettingSectionHeader(title: localeStore.t("support"), topPadding: 20)
                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("feedback"),
                        subtitle: localeStore.t("feedback_desc"),
                        icon: .feedback,
                        iconColor: Color(nsColor: .systemOrange)
                    ) {
                        openURL("https://github.com/CrossPaste/crosspaste-desktop/issues")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("contact_us"),
                        subtitle: localeStore.t("contact_us_desc"),
                        icon: .mail,
                        iconColor: Color(nsColor: .systemTeal)
                    ) {
                        openURL("mailto:support@crosspaste.com")
                    }
                }

                // Footer
                VStack(spacing: 6) {
                    HStack(spacing: 6) {
                        Text("Made with")
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                        CrossPasteIconView(.favorite, size: 12)
                            .foregroundStyle(Color(red: 0.937, green: 0.267, blue: 0.267))
                        Text("by CrossPaste Team")
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                    }
                    Text("© 2024 Compile Future")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                }
                .padding(.vertical, 18)
            }
            .padding(.horizontal, 16)
        }
    }

    private func socialButton(icon: CrossPasteIcon, url: String) -> some View {
        Button {
            openURL(url)
        } label: {
            CrossPasteIconView(icon, size: 18)
                .foregroundStyle(.secondary)
                .frame(width: 40, height: 40)
                .background(
                    Circle()
                        .fill(Color.primary.opacity(0.07))
                )
        }
        .buttonStyle(.plain)
    }

    private func openURL(_ raw: String) {
        if let url = URL(string: raw) {
            NSWorkspace.shared.open(url)
        }
    }
}

// MARK: - Share & Placeholder Views

struct ShareRouteView: View {
    @ObservedObject var localeStore: LocaleStore
    @State private var copied = false

    var body: some View {
        VStack(spacing: 16) {
            CrossPasteIconView(.share, size: 36)
                .foregroundStyle(Color.accentColor)
            Text(localeStore.t("share_title"))
                .font(.system(size: 15, weight: .semibold))
                .multilineTextAlignment(.center)
            Text(localeStore.t("share_content"))
                .font(.system(size: 13))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            Button(copied ? localeStore.t("copied") : localeStore.t("copy")) {
                let text = "\(localeStore.t("share_title"))\n\(localeStore.t("share_content")) https://crosspaste.com"
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(text, forType: .string)
                copied = true
            }
            .buttonStyle(.borderedProminent)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

struct PlaceholderRouteView: View {
    let icon: CrossPasteIcon
    let title: String
    let subtitle: String

    var body: some View {
        VStack(spacing: 12) {
            CrossPasteIconView(icon, size: 36)
                .foregroundStyle(.secondary)
            Text(title)
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(.primary)
            Text(subtitle)
                .font(.system(size: 13))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 300)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
