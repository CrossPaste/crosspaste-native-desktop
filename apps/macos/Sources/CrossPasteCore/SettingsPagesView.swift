import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Shared Setting Building Blocks (Kotlin `Settings.kt`, `Settings.desktop.kt`, `SectionHeader.kt` parity)

private struct SettingSectionHeader: View {
    let title: String
    var topPadding: CGFloat = 0

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack {
            Text(title)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(theme.sectionTitleColor)
            Spacer()
        }
        .padding(.top, topPadding)
        .padding(.horizontal, CrossPasteUISize.tiny)
        .padding(.bottom, CrossPasteUISize.tiny3X)
    }
}

private struct SettingSectionCard<Content: View>: View {
    @ViewBuilder let content: Content

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(
            cornerRadius: CrossPasteUISize.sectionCardCornerRadius,
            style: .continuous
        )
        VStack(spacing: 0) {
            content
        }
        .background(theme.sectionCardBackground)
        .clipShape(shape)
        .overlay(
            shape.stroke(theme.sectionCardBorder, lineWidth: CrossPasteUISize.tiny5X)
        )
    }
}

private struct SettingRowDivider: View {
    var leadingInset: CGFloat = CrossPasteUISize.settingDividerLeadingInset

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        Rectangle()
            .fill(theme.outlineVariant)
            .frame(height: CrossPasteUISize.tiny5X)
            .padding(.leading, leadingInset)
    }
}

private struct SettingIconBadge: View {
    let icon: CrossPasteIcon
    let iconColor: IconColorPair
    var isSmall: Bool = false

    var body: some View {
        let badgeSize = CrossPasteUISize.iconBadgeSize(isSmall: isSmall)
        let glyphSize = CrossPasteUISize.iconGlyphSize(isSmall: isSmall)
        let cornerRadius = CrossPasteUISize.iconBadgeCornerRadius(isSmall: isSmall)

        ZStack {
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(Color(argb: iconColor.bgColor))
                .frame(width: badgeSize, height: badgeSize)
            CrossPasteIconView(icon, size: glyphSize)
                .foregroundStyle(Color(argb: iconColor.color))
        }
    }
}

private struct SettingNavRow: View {
    let title: String
    var subtitle: String? = nil
    var icon: CrossPasteIcon? = nil
    var iconColor: IconColorPair? = nil
    var isSmall: Bool = false
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: CrossPasteUISize.medium) {
                if let icon, let iconColor {
                    SettingIconBadge(icon: icon, iconColor: iconColor, isSmall: isSmall)
                }
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(.system(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(1)
                    if let subtitle, !subtitle.isEmpty {
                        Text(subtitle)
                            .font(.system(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineLimit(2)
                    }
                }
                Spacer(minLength: CrossPasteUISize.tiny)
                CrossPasteIconView(.chevronRight, size: 20)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, isSmall ? 8 : 12)
            .frame(
                minHeight: isSmall
                    ? CrossPasteUISize.smallSettingRowMinHeight
                    : CrossPasteUISize.settingRowMinHeight
            )
            .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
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
    var iconColor: IconColorPair? = nil
    var isSmall: Bool = false
    let isOn: Bool
    let onChange: (Bool) -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        HStack(spacing: CrossPasteUISize.medium) {
            if let icon, let iconColor {
                SettingIconBadge(icon: icon, iconColor: iconColor, isSmall: isSmall)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(.system(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.system(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            Toggle(
                "",
                isOn: Binding(
                    get: { isOn },
                    set: { onChange($0) }
                )
            )
            .labelsHidden()
            .toggleStyle(.switch)
            .controlSize(isSmall ? .small : .regular)
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, isSmall ? 8 : 12)
        .frame(
            minHeight: isSmall
                ? CrossPasteUISize.smallSettingRowMinHeight
                : CrossPasteUISize.settingRowMinHeight
        )
        .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
        .contentShape(Rectangle())
        .onTapGesture {
            onChange(!isOn)
        }
        .onHover { isHovered = $0 }
    }
}

private struct SettingNumberRow: View {
    let title: String
    var subtitle: String? = nil
    var isSmall: Bool = true
    let value: Int
    let range: ClosedRange<Int>
    let step: Int
    let unitSuffix: String
    let onChange: (Int) -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack(spacing: CrossPasteUISize.medium) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(.system(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.system(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            HStack(spacing: 6) {
                Text("\(value)\(unitSuffix)")
                    .font(.system(size: 13, weight: .medium).monospacedDigit())
                    .foregroundStyle(theme.onSurfaceVariant)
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
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, isSmall ? 8 : 12)
        .frame(
            minHeight: isSmall
                ? CrossPasteUISize.smallSettingRowMinHeight
                : CrossPasteUISize.settingRowMinHeight
        )
    }
}

// MARK: - Settings Root (`SettingsContentView.kt` + `MainSettingsContentView.kt` + `ClipboardSettingsEntryView.kt`)

struct SettingsRootView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme
    @State private var languageRowAnchor: NSView?

    private var currentLanguageDisplayName: String {
        if let info = localeStore.supportedLocales.first(where: { $0.code == localeStore.snapshot.locale }) {
            return info.displayName
        }
        return localeStore.t("current_language")
    }

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionHeader(title: localeStore.t("general"))

                SettingSectionCard {
                    languageRow
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("appearance_settings"),
                        subtitle: localeStore.t("appearance_settings_desc"),
                        icon: .palette,
                        iconColor: theme.iconColors.purple
                    ) {
                        router.navigate(to: .appearanceSettings)
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("launch_at_startup"),
                        icon: .rocketLaunch,
                        iconColor: theme.iconColors.rose,
                        isOn: settingsStore.snapshot.enableAutoStartUp
                    ) { enabled in
                        settingsStore.update(SettingsPatch(enableAutoStartUp: enabled))
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("about"),
                        subtitle: "v\(settingsStore.snapshot.appVersion)",
                        icon: .info,
                        iconColor: theme.iconColors.blue
                    ) {
                        router.navigate(to: .about)
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("pasteboard"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("pasteboard_settings"),
                        subtitle: localeStore.t("pasteboard_settings_desc"),
                        icon: .contentPaste,
                        iconColor: theme.iconColors.indigo
                    ) {
                        router.navigate(to: .pasteboardSettings)
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("network_settings"),
                        subtitle: localeStore.t("network_settings_desc"),
                        icon: .sync,
                        iconColor: theme.iconColors.green
                    ) {
                        router.navigate(to: .networkSettings)
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("storage_settings"),
                        subtitle: localeStore.t("storage_settings_desc"),
                        icon: .storage,
                        iconColor: theme.iconColors.amber
                    ) {
                        router.navigate(to: .storageSettings)
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }

    /// 1:1 visual match with Kotlin `LanguageSettingItemView.kt`: a standard list row with
    /// indigo icon badge, current language subtitle, and trailing chevron that opens a native
    /// `NSMenu` anchored to the row.
    private var languageRow: some View {
        SettingNavRow(
            title: localeStore.t("language"),
            subtitle: currentLanguageDisplayName,
            icon: .language,
            iconColor: theme.iconColors.indigo
        ) {
            LanguageMenuPresenter.present(
                from: languageRowAnchor,
                locales: localeStore.supportedLocales,
                currentLocale: localeStore.snapshot.locale,
                isRTL: localeStore.swiftUILayoutDirection == .rightToLeft
            ) { code in
                _ = try? localeStore.setLocale(code)
            }
        }
        .background(
            MenuAnchorRepresentable { view in
                if languageRowAnchor !== view {
                    languageRowAnchor = view
                }
            }
        )
    }
}

/// Captures the backing `NSView` for a SwiftUI row so native `NSMenu.popUp` can anchor to it.
private struct MenuAnchorRepresentable: NSViewRepresentable {
    let onResolve: (NSView) -> Void

    func makeNSView(context: Context) -> NSView {
        let view = NSView(frame: .zero)
        DispatchQueue.main.async {
            onResolve(view)
        }
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        DispatchQueue.main.async {
            onResolve(nsView)
        }
    }
}

/// Builds and presents the native macOS locale selection `NSMenu` anchored to the Language row.
@MainActor
public enum LanguageMenuPresenter {
    private final class MenuTarget: NSObject {
        let onSelect: (String) -> Void

        init(onSelect: @escaping (String) -> Void) {
            self.onSelect = onSelect
        }

        @objc func handleSelect(_ sender: NSMenuItem) {
            guard let code = sender.representedObject as? String else { return }
            onSelect(code)
        }
    }

    public static func buildMenu(
        locales: [LocaleInfo],
        currentLocale: String,
        onSelect: @escaping (String) -> Void
    ) -> (menu: NSMenu, target: AnyObject) {
        let target = MenuTarget(onSelect: onSelect)
        let menu = NSMenu()
        menu.autoenablesItems = false
        for info in locales {
            let item = NSMenuItem(
                title: info.displayName,
                action: #selector(MenuTarget.handleSelect(_:)),
                keyEquivalent: ""
            )
            item.target = target
            item.representedObject = info.code
            item.state = info.code == currentLocale ? .on : .off
            menu.addItem(item)
        }
        return (menu, target)
    }

    /// Computes the top-left origin in `anchorBounds` coordinates so the menu opens downward
    /// below the language row, aligned to its trailing edge (right in LTR, left in RTL).
    public static func popupOrigin(
        anchorBounds: NSRect,
        isFlipped: Bool,
        menuWidth: CGFloat,
        isRTL: Bool
    ) -> NSPoint {
        let effectiveWidth = menuWidth > 0 ? menuWidth : 120
        let edgeInset = CrossPasteUISize.tiny
        let x: CGFloat = isRTL
            ? anchorBounds.minX + edgeInset
            : max(anchorBounds.minX + edgeInset, anchorBounds.maxX - effectiveWidth - edgeInset)
        let y: CGFloat = isFlipped ? anchorBounds.maxY : anchorBounds.minY
        return NSPoint(x: x, y: y)
    }

    public static func present(
        from anchorView: NSView?,
        locales: [LocaleInfo],
        currentLocale: String,
        isRTL: Bool,
        onSelect: @escaping (String) -> Void
    ) {
        let (menu, target) = buildMenu(
            locales: locales,
            currentLocale: currentLocale,
            onSelect: onSelect
        )
        withExtendedLifetime(target) {
            if let anchorView, anchorView.window != nil {
                menu.update()
                let origin = popupOrigin(
                    anchorBounds: anchorView.bounds,
                    isFlipped: anchorView.isFlipped,
                    menuWidth: menu.size.width,
                    isRTL: isRTL
                )
                // Pass `positioning: nil` so the menu opens downward from `origin` below the
                // row instead of shifting upward to center the checked locale (which overflows
                // past the top of the window for locales near the bottom of the list).
                menu.popUp(positioning: nil, at: origin, in: anchorView)
            } else {
                menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
            }
        }
    }
}

// MARK: - Appearance (`AppearanceSettingsContentView.kt` + `ThemeSettingItem.kt`)

struct AppearanceSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    let onPreviewSearchWindowHeight: (CGFloat) -> Void
    let onEndSearchWindowHeightPreview: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var sliderHeight: Double = Double(SearchWindowMetrics.defaultHeight)
    @State private var previewHideTask: Task<Void, Never>?

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .palette, iconColor: theme.iconColors.purple)
                        Text(localeStore.t("theme"))
                            .font(.system(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        ThemeModeSlider(selectedMode: settingsStore.snapshot.themeMode) { mode in
                            settingsStore.update(SettingsPatch(themeMode: mode))
                        }
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("search_window"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .height, iconColor: theme.iconColors.blue)
                        Text(localeStore.t("search_window_height"))
                            .font(.system(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Spacer(minLength: CrossPasteUISize.tiny)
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
                        .frame(width: 144)
                        .onChange(of: sliderHeight) { _, newValue in
                            let rounded = CGFloat(newValue.rounded())
                            if Int(rounded) != Int(settingsStore.snapshot.searchWindowHeight) {
                                onPreviewSearchWindowHeight(rounded)
                                schedulePreviewHide()
                            }
                        }
                        Text("\(Int(sliderHeight.rounded()))")
                            .font(.system(size: 14).monospacedDigit())
                            .foregroundStyle(theme.onSurface)
                            .frame(width: 32, alignment: .trailing)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("dock"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("show_dock_icon"),
                        subtitle: localeStore.t("show_dock_icon_description"),
                        icon: .dock,
                        iconColor: theme.iconColors.cyan,
                        isOn: settingsStore.snapshot.showDockIcon
                    ) { showDock in
                        settingsStore.update(SettingsPatch(showDockIcon: showDock))
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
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

    @Environment(\.crossPasteTheme) private var theme

    private let modes: [(ThemeMode, CrossPasteIcon)] = [
        (.light, .lightMode),
        (.system, .routine),
        (.dark, .darkMode),
    ]

    var body: some View {
        HStack(spacing: 0) {
            ForEach(modes, id: \.0) { mode, icon in
                let isSelected = mode == selectedMode
                Button {
                    onSelect(mode)
                } label: {
                    CrossPasteIconView(icon, size: 18)
                        .foregroundStyle(isSelected ? theme.onPrimary : theme.onSurfaceVariant)
                        .frame(width: 46, height: 28)
                        .background(
                            Capsule()
                                .fill(isSelected ? theme.primary : Color.clear)
                        )
                        .contentShape(Capsule())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(2)
        .background(
            Capsule()
                .fill(theme.surfaceContainerHighest)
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
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("enable_pasteboard_listening"),
                        isSmall: true,
                        isOn: s.enablePasteboardListening
                    ) { v in
                        settingsStore.update(SettingsPatch(enablePasteboardListening: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(
                        title: localeStore.t("enable_skip_pre_launch_pasteboard_content"),
                        isSmall: true,
                        isOn: s.enableSkipPreLaunchPasteboardContent
                    ) { v in
                        settingsStore.update(SettingsPatch(enableSkipPreLaunchPasteboardContent: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(
                        title: localeStore.t("paste_primary_type_only"),
                        isSmall: true,
                        isOn: s.pastePrimaryTypeOnly
                    ) { v in
                        settingsStore.update(SettingsPatch(pastePrimaryTypeOnly: v))
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

// MARK: - Network / Sync (`NetworkSettingsContentView.kt`)

struct NetworkSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let s = settingsStore.snapshot
        ScrollView(.vertical) {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("enable_encrypt_sync"),
                        isSmall: true,
                        isOn: s.enableEncryptSync
                    ) { v in
                        settingsStore.update(SettingsPatch(enableEncryptSync: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(
                        title: localeStore.t("enable_clipboard_relay"),
                        isSmall: true,
                        isOn: s.enableClipboardRelay
                    ) { v in
                        settingsStore.update(SettingsPatch(enableClipboardRelay: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(
                        title: localeStore.t("enable_auto_paste_pull"),
                        isSmall: true,
                        isOn: s.enableAutoPastePull
                    ) { v in
                        settingsStore.update(SettingsPatch(enableAutoPastePull: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(
                        title: localeStore.t("enable_auto_pull_write_clipboard"),
                        isSmall: true,
                        isOn: s.enableAutoPullWriteClipboard
                    ) { v in
                        settingsStore.update(SettingsPatch(enableAutoPullWriteClipboard: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(
                        title: localeStore.t("enable_remote_show_pairing_code"),
                        isSmall: true,
                        isOn: s.enableRemoteShowPairingCode
                    ) { v in
                        settingsStore.update(SettingsPatch(enableRemoteShowPairingCode: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    HStack(spacing: CrossPasteUISize.medium) {
                        Text(localeStore.t("port"))
                            .font(.system(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        Text("\(s.port)")
                            .font(.system(size: 13, weight: .medium).monospacedDigit())
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 8)
                    .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("sync_content_types"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingSwitchRow(title: localeStore.t("text"), isSmall: true, isOn: s.enableSyncText) { v in
                        settingsStore.update(SettingsPatch(enableSyncText: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(title: localeStore.t("link"), isSmall: true, isOn: s.enableSyncUrl) { v in
                        settingsStore.update(SettingsPatch(enableSyncUrl: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(title: localeStore.t("html"), isSmall: true, isOn: s.enableSyncHtml) { v in
                        settingsStore.update(SettingsPatch(enableSyncHtml: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(title: localeStore.t("rtf"), isSmall: true, isOn: s.enableSyncRtf) { v in
                        settingsStore.update(SettingsPatch(enableSyncRtf: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(title: localeStore.t("image"), isSmall: true, isOn: s.enableSyncImage) { v in
                        settingsStore.update(SettingsPatch(enableSyncImage: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(title: localeStore.t("file"), isSmall: true, isOn: s.enableSyncFile) { v in
                        settingsStore.update(SettingsPatch(enableSyncFile: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(title: localeStore.t("color"), isSmall: true, isOn: s.enableSyncColor) { v in
                        settingsStore.update(SettingsPatch(enableSyncColor: v))
                    }
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    SettingSwitchRow(
                        title: localeStore.t("enabled_sync_file_size_limit"),
                        isSmall: true,
                        isOn: s.enabledSyncFileSizeLimit
                    ) { v in
                        settingsStore.update(SettingsPatch(enabledSyncFileSizeLimit: v))
                    }
                    if s.enabledSyncFileSizeLimit {
                        SettingRowDivider(leadingInset: CrossPasteUISize.medium)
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
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

// MARK: - Storage (`StorageSettingsContentView.kt`)

struct StorageSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let s = settingsStore.snapshot
        ScrollView(.vertical) {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(localeStore.t("storage_path"))
                            .font(.system(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Text(s.effectiveStoragePath.isEmpty ? "Default" : s.effectiveStoragePath)
                            .font(.system(size: 12).monospaced())
                            .foregroundStyle(theme.onSurfaceVariant)
                            .textSelection(.enabled)
                            .lineLimit(3)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

// MARK: - Shortcuts (`ShortcutKeysContentView.kt`)

struct ShortcutKeysView: View {
    @ObservedObject var localeStore: LocaleStore
    @Environment(\.crossPasteTheme) private var theme
    @State private var isTrusted: Bool = AXIsProcessTrusted()

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: CrossPasteUISize.tiny) {
                if !isTrusted {
                    HStack(spacing: 10) {
                        CrossPasteIconView(.accessibility, size: 20)
                            .foregroundStyle(theme.warningColor)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(localeStore.t("accessibility_permission_btn"))
                                .font(.system(size: 13, weight: .semibold))
                                .foregroundStyle(theme.warningOnContainer)
                            Text("Grant Accessibility permission for automatic paste and global shortcuts.")
                                .font(.system(size: 11.5))
                                .foregroundStyle(theme.warningOnContainer.opacity(0.85))
                        }
                        Spacer()
                        Button(localeStore.t("open_settings")) {
                            PasteActionController.openAccessibilitySettings()
                        }
                        .controlSize(.small)
                    }
                    .padding(12)
                    .background(
                        RoundedRectangle(
                            cornerRadius: CrossPasteUISize.small2X,
                            style: .continuous
                        )
                        .fill(theme.warningContainer)
                    )
                }

                SettingSectionHeader(title: localeStore.t("paste_action"))
                SettingSectionCard {
                    shortcutRow("paste_plain_text", shortcut: nil)
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    shortcutRow("paste_primary_type", shortcut: nil)
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    shortcutRow("paste_local_last", shortcut: nil)
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    shortcutRow("paste_remote_last", shortcut: nil)
                }

                SettingSectionHeader(
                    title: localeStore.t("toggle_window"),
                    topPadding: CrossPasteUISize.medium
                )
                SettingSectionCard {
                    shortcutRow("show_main", shortcut: nil)
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    shortcutRow("show_search", shortcut: GlobalHotKeyManager.defaultDisplayString)
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    shortcutRow("show_paste_panel", shortcut: nil)
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    shortcutRow("hide_window", shortcut: nil)
                }

                SettingSectionHeader(
                    title: localeStore.t("quick_action"),
                    topPadding: CrossPasteUISize.medium
                )
                SettingSectionCard {
                    shortcutRow("toggle_pasteboard_monitoring", shortcut: nil)
                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                    shortcutRow("toggle_encrypt", shortcut: nil)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            isTrusted = AXIsProcessTrusted()
        }
    }

    private func shortcutRow(_ key: String, shortcut: String?) -> some View {
        HStack {
            Text(localeStore.t(key))
                .font(.system(size: 14, weight: .regular))
                .foregroundStyle(theme.onSurface)
            Spacer()
            if let shortcut {
                Text(shortcut)
                    .font(.system(size: 12, weight: .medium).monospaced())
                    .foregroundStyle(theme.onSurface)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .fill(theme.surfaceContainerHighest)
                    )
            } else {
                Text(localeStore.t("unassigned"))
                    .font(.system(size: 12))
                    .foregroundStyle(theme.onSurfaceVariant)
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 8)
        .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
    }
}

// MARK: - About (`AboutContentView.kt`)

struct AboutSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        ScrollView(.vertical) {
            VStack(spacing: 0) {
                // Brand Section
                VStack(spacing: 0) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 18, style: .continuous)
                            .fill(theme.brandGradient)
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
                        .foregroundStyle(theme.onSurface)
                        .padding(.top, 14)

                    Text("Version \(settingsStore.snapshot.appVersion)")
                        .font(.system(size: 12))
                        .foregroundStyle(theme.onSurfaceVariant)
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
                        iconColor: theme.iconColors.blue
                    ) {
                        openURL("https://crosspaste.com")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("getting_started"),
                        subtitle: localeStore.t("getting_started_desc"),
                        icon: .school,
                        iconColor: theme.iconColors.green
                    ) {
                        openURL("https://crosspaste.com/tutorial/pasteboard")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("change_log"),
                        subtitle: localeStore.t("change_log_desc"),
                        icon: .autoAwesome,
                        iconColor: theme.iconColors.purple
                    ) {
                        router.navigateAndClearStack(to: .changeLog)
                    }
                }

                // Support Section
                SettingSectionHeader(
                    title: localeStore.t("support"),
                    topPadding: CrossPasteUISize.large2X
                )
                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("feedback"),
                        subtitle: localeStore.t("feedback_desc"),
                        icon: .feedback,
                        iconColor: theme.iconColors.amber
                    ) {
                        openURL("https://github.com/CrossPaste/crosspaste-desktop/issues")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("contact_us"),
                        subtitle: localeStore.t("contact_us_desc"),
                        icon: .mail,
                        iconColor: theme.iconColors.cyan
                    ) {
                        openURL("mailto:support@crosspaste.com")
                    }
                }

                // Footer
                VStack(spacing: 6) {
                    HStack(spacing: 6) {
                        Text("Made with")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.onSurfaceVariant)
                        CrossPasteIconView(.favorite, size: 12)
                            .foregroundStyle(theme.error)
                        Text("by CrossPaste Team")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                    Text("© 2024 Compile Future")
                        .font(.system(size: 11))
                        .foregroundStyle(theme.onSurfaceVariant)
                }
                .padding(.vertical, 18)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
        }
    }

    private func socialButton(icon: CrossPasteIcon, url: String) -> some View {
        Button {
            openURL(url)
        } label: {
            CrossPasteIconView(icon, size: 18)
                .foregroundStyle(theme.onSurfaceVariant)
                .frame(width: 40, height: 40)
                .background(
                    Circle()
                        .fill(theme.surfaceContainerHighest)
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
    @Environment(\.crossPasteTheme) private var theme
    @State private var copied = false

    var body: some View {
        VStack(spacing: 16) {
            CrossPasteIconView(.share, size: 36)
                .foregroundStyle(theme.primary)
            Text(localeStore.t("share_title"))
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(theme.onSurface)
                .multilineTextAlignment(.center)
            Text(localeStore.t("share_content"))
                .font(.system(size: 13))
                .foregroundStyle(theme.onSurfaceVariant)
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

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(spacing: 12) {
            CrossPasteIconView(icon, size: 36)
                .foregroundStyle(theme.onSurfaceVariant)
            Text(title)
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(theme.onSurface)
            Text(subtitle)
                .font(.system(size: 13))
                .foregroundStyle(theme.onSurfaceVariant)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 300)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
