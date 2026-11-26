import AppKit
import CrossPasteFFI
import SwiftUI
import UniformTypeIdentifiers

/// 1:1 macOS implementation of Kotlin `CrossPasteMainWindowContent.kt`, `MainMenuView.kt`, and
/// `WindowDecoration.kt`: `160 pt` sidebar + `1 pt` vertical divider + `440 pt` content column.
public struct MainWindowView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var shortcutsStore: ShortcutsStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var notificationStore: NotificationStore
    @ObservedObject public var updateStore: UpdateCheckStore
    @ObservedObject public var router: MainWindowRouter
    @ObservedObject private var systemAppearance: SystemAppearanceObserver

    @State private var isBackHeaderHovered = false

    public let alwaysOnTop: Bool
    public let isWindowVisible: Bool
    public let isWindowMiniaturized: Bool
    public let allowLocalPairingAcceptance: Bool
    public let onUserNavigation: () -> Void
    public let onToggleAlwaysOnTop: () -> Void
    public let onPreviewSearchWindowHeight: (CGFloat) -> Void
    public let onEndSearchWindowHeightPreview: () -> Void
    public let onQuit: () -> Void

    private var theme: CrossPasteTheme {
        CrossPasteTheme.resolve(
            themeMode: settingsStore.snapshot.themeMode,
            isSystemDark: systemAppearance.isSystemDark,
            fontURI: settingsStore.snapshot.font
        )
    }

    @MainActor
    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        shortcutsStore: ShortcutsStore? = nil,
        devicesStore: DevicesStore,
        storageStore: StorageStore? = nil,
        notificationStore: NotificationStore,
        updateStore: UpdateCheckStore? = nil,
        router: MainWindowRouter,
        systemAppearance: SystemAppearanceObserver? = nil,
        alwaysOnTop: Bool,
        isWindowVisible: Bool = true,
        isWindowMiniaturized: Bool = false,
        allowLocalPairingAcceptance: Bool = true,
        onUserNavigation: @escaping () -> Void = {},
        onToggleAlwaysOnTop: @escaping () -> Void,
        onPreviewSearchWindowHeight: @escaping (CGFloat) -> Void,
        onEndSearchWindowHeightPreview: @escaping () -> Void,
        onQuit: @escaping () -> Void
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.shortcutsStore = shortcutsStore ?? ShortcutsStore()
        self.devicesStore = devicesStore
        self.storageStore = storageStore ?? StorageStore()
        self.notificationStore = notificationStore
        self.updateStore = updateStore ?? UpdateCheckStore()
        self.router = router
        self._systemAppearance = ObservedObject(wrappedValue: systemAppearance ?? .shared)
        self.alwaysOnTop = alwaysOnTop
        self.isWindowVisible = isWindowVisible
        self.isWindowMiniaturized = isWindowMiniaturized
        self.allowLocalPairingAcceptance = allowLocalPairingAcceptance
        self.onUserNavigation = onUserNavigation
        self.onToggleAlwaysOnTop = onToggleAlwaysOnTop
        self.onPreviewSearchWindowHeight = onPreviewSearchWindowHeight
        self.onEndSearchWindowHeightPreview = onEndSearchWindowHeightPreview
        self.onQuit = onQuit
    }

    public var body: some View {
        let activeTheme = theme
        ZStack {
            HStack(spacing: 0) {
                sidebarColumn
                    .frame(width: MainWindowMetrics.sidebarWidth)
                    .frame(maxHeight: .infinity)
                    .background(activeTheme.sidebarBackground)

                Rectangle()
                    .fill(activeTheme.outlineVariant)
                    .frame(width: MainWindowMetrics.dividerWidth)
                    .frame(maxHeight: .infinity)

                contentColumn
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(activeTheme.contentBackground)
            }

            DevicesModalOverlay(
                localeStore: localeStore,
                devicesStore: devicesStore
            )

            ShortcutsModalOverlay(
                localeStore: localeStore,
                shortcutsStore: shortcutsStore,
                notificationStore: notificationStore
            )

            StorageModalOverlay(
                localeStore: localeStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )

            UpdateAvailableModalOverlay(
                localeStore: localeStore,
                updateStore: updateStore
            )

            NotificationToastOverlay(notificationStore: notificationStore)

            TokenPopupOverlay(
                localeStore: localeStore,
                devicesStore: devicesStore
            )
        }
        .ignoresSafeArea(.container, edges: .top)
        .environment(\.crossPasteTheme, activeTheme)
        .environment(\.crossPasteFontFamily, activeTheme.fontFamily)
        .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
        .environment(\.colorScheme, activeTheme.colorScheme)
        .preferredColorScheme(activeTheme.colorScheme)
        .onDrop(of: [.fileURL], isTargeted: nil) { providers in
            handleDroppedArchiveProviders(providers)
        }
        .onChange(of: router.currentRoute) { oldRoute, nextRoute in
            if isWindowVisible && !allowLocalPairingAcceptance && oldRoute != nextRoute {
                onUserNavigation()
            }
        }
    }

    // MARK: - Sidebar (`MainMenuView.kt`, 160 pt)

    private var sidebarColumn: some View {
        GeometryReader { proxy in
            MainWindowScrollView {
                VStack(spacing: 0) {
                    // Reserve top space for macOS traffic lights (64 pt windowDecorationHeight).
                    Color.clear
                        .frame(height: MainWindowMetrics.windowDecorationHeight)

                    // Top primary group (height 36, icon 18, font 14)
                    VStack(spacing: 2) {
                        sidebarButton(route: .devices, icon: .devices, compact: false)
                        sidebarButton(route: .pairingCode, icon: .vpnKey, compact: false)
                        sidebarButton(route: .settings, icon: .settings, compact: false)
                        sidebarButton(route: .extension, icon: .extension, compact: false)
                    }
                    .padding(.horizontal, 8)

                    Spacer(minLength: 16)

                    // Bottom secondary group (height 34, icon 16, font 13)
                    VStack(spacing: 2) {
                        Rectangle()
                            .fill(theme.outlineVariant)
                            .frame(height: 1)
                            .padding(.horizontal, 4)
                            .padding(.bottom, 4)

                        sidebarButton(route: .importData, icon: .download, compact: true)
                        sidebarButton(route: .exportData, icon: .upload, compact: true)
                        sidebarButton(route: .shortcutKeys, icon: .keyboard, compact: true)
                        sidebarButton(route: .share, icon: .share, compact: true)
                        sidebarButton(route: .about, icon: .info, compact: true)
                        sidebarButton(
                            route: .changeLog,
                            icon: .autoAwesome,
                            compact: true,
                            showBadge: settingsStore.snapshot.showChangelogBadge
                        )

                        SidebarActionRow(
                            title: localeStore.t("check_for_updates"),
                            icon: .refresh,
                            selected: false,
                            compact: true,
                            tintColor: nil
                        ) {
                            updateStore.checkForUpdates(
                                settings: settingsStore.snapshot,
                                localeStore: localeStore,
                                notificationStore: notificationStore,
                                userInitiated: true
                            )
                        }

                        SidebarActionRow(
                            title: localeStore.t("quit"),
                            icon: .exitToApp,
                            selected: false,
                            compact: true,
                            tintColor: theme.error
                        ) {
                            onQuit()
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.bottom, 16)
                }
                .frame(minHeight: proxy.size.height)
            }
        }
    }

    private func sidebarButton(
        route: MainWindowRoute,
        icon: CrossPasteIcon,
        compact: Bool,
        showBadge: Bool = false
    ) -> some View {
        SidebarActionRow(
            title: localeStore.t(route.titleKey),
            icon: icon,
            selected: router.sidebarRoot == route,
            compact: compact,
            tintColor: nil,
            showBadge: showBadge
        ) {
            onUserNavigation()
            router.navigateAndClearStack(to: route)
        }
    }

    // MARK: - Content Column (`WindowDecoration.kt` + `DesktopScreenProvider.kt`)

    private var contentColumn: some View {
        VStack(spacing: 0) {
            topDecorationBar

            if let errorMessage = settingsStore.lastErrorMessage {
                HStack(spacing: 8) {
                    CrossPasteIconView(.warningFilled, size: 15)
                        .foregroundStyle(theme.onErrorContainer)
                    Text(errorMessage)
                        .font(theme.font(size: 12))
                        .foregroundStyle(theme.onErrorContainer)
                        .lineLimit(2)
                    Spacer()
                    Button {
                        settingsStore.lastErrorMessage = nil
                    } label: {
                        CrossPasteIconView(.close, size: 14)
                            .foregroundStyle(theme.onErrorContainer)
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(theme.errorContainer)
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
            }

            routeContent
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .disabled(!settingsStore.isAttached && !settingsStore.allowOfflineMutations)
        }
    }

    private var topDecorationBar: some View {
        HStack(spacing: 8) {
            if router.canNavigateBack {
                Button {
                    router.navigateBack()
                } label: {
                    topHeaderTitleContent(showBackIcon: true)
                        .padding(.leading, isBackHeaderHovered ? 8 : 0)
                        .padding(.trailing, 16)
                        .frame(height: 48)
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(isBackHeaderHovered ? theme.onSurface.opacity(0.16) : Color.clear)
                        )
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { hovered in
                    withAnimation(.easeInOut(duration: 0.15)) {
                        isBackHeaderHovered = hovered
                    }
                }
            } else {
                topHeaderTitleContent(showBackIcon: false)
                    .padding(.trailing, 16)
                    .frame(height: 48)
            }

            Spacer()

            // Notification center bell button (mirrors Kotlin `MainWindow.kt`)
            let notificationCenterOpen = router.currentRoute == .notificationCenter
            Button {
                onUserNavigation()
                router.navigate(to: .notificationCenter)
            } label: {
                ZStack(alignment: .topTrailing) {
                    CrossPasteIconView(.notifications, size: 20)
                        .foregroundStyle(
                            notificationCenterOpen
                                ? theme.onSurfaceVariant.opacity(0.45)
                                : theme.onSurface
                        )
                        .frame(width: 32, height: 32)
                    if notificationStore.hasSavedNotifications && !notificationCenterOpen {
                        Circle()
                            .fill(theme.primary)
                            .frame(width: 7, height: 7)
                            .offset(x: -5, y: 5)
                    }
                }
            }
            .buttonStyle(.plain)
            .disabled(notificationCenterOpen)
            .help(localeStore.t("notification_center"))

            Button(action: onToggleAlwaysOnTop) {
                CrossPasteIconView(alwaysOnTop ? .pushPinFilled : .pushPin, size: 20)
                    .foregroundStyle(alwaysOnTop ? theme.primary : theme.onSurface)
                    .frame(width: 32, height: 32)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(alwaysOnTop ? theme.primaryContainer : Color.clear)
                    )
            }
            .buttonStyle(.plain)
            .help(localeStore.t("always_on_top"))
        }
        .padding(.horizontal, 16)
        .frame(height: MainWindowMetrics.windowDecorationHeight)
    }

    private func topHeaderTitleContent(showBackIcon: Bool) -> some View {
        HStack(spacing: 4) {
            if showBackIcon {
                CrossPasteIconView(.chevronLeft, size: 24)
                    .foregroundStyle(theme.onSurface)
            }
            Text(localeStore.t(router.currentRoute.titleKey))
                .font(theme.font(size: 24, weight: .regular))
                .foregroundStyle(theme.onSurface)
                .lineLimit(1)
        }
        .padding(.vertical, 6)
    }

    @ViewBuilder
    private var routeContent: some View {
        switch router.currentRoute {
        case .settings:
            SettingsRootView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                router: router
            )
        case .appearanceSettings:
            AppearanceSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                onPreviewSearchWindowHeight: onPreviewSearchWindowHeight,
                onEndSearchWindowHeightPreview: onEndSearchWindowHeightPreview
            )
        case .pasteboardSettings:
            PasteboardSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                router: router
            )
        case .sourceControl:
            SourceControlView(
                localeStore: localeStore,
                settingsStore: settingsStore
            )
        case .networkSettings:
            NetworkSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: devicesStore
            )
        case .storageSettings:
            StorageSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
        case .shortcutKeys:
            ShortcutKeysView(
                localeStore: localeStore,
                shortcutsStore: shortcutsStore
            )
        case .about:
            AboutSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                router: router
            )
        case .devices:
            DevicesPageView(
                localeStore: localeStore,
                devicesStore: devicesStore,
                router: router
            )
        case let .deviceDetail(appInstanceId):
            DeviceDetailPageView(
                localeStore: localeStore,
                devicesStore: devicesStore,
                router: router,
                appInstanceId: appInstanceId
            )
        case let .nearbyDeviceDetail(appInstanceId):
            NearbyDeviceDetailPageView(
                localeStore: localeStore,
                devicesStore: devicesStore,
                router: router,
                appInstanceId: appInstanceId
            )
        case .pairingCode:
            PairingCodePageView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: devicesStore,
                isWindowVisible: isWindowVisible,
                isWindowMiniaturized: isWindowMiniaturized,
                allowLocalPairingAcceptance: allowLocalPairingAcceptance
            )
        case .extension:
            ExtensionHubView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                notificationStore: notificationStore,
                router: router
            )
        case .ocrSettings:
            OCRSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore
            )
        case .cliTool:
            CliToolView(
                localeStore: localeStore,
                notificationStore: notificationStore
            )
        case .mcpSettings:
            McpExtensionView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                notificationStore: notificationStore
            )
        case .plugins:
            PluginsExtensionView(
                localeStore: localeStore,
                settingsStore: settingsStore
            )
        case .notificationCenter:
            NotificationCenterView(
                localeStore: localeStore,
                notificationStore: notificationStore
            )
        case .importData:
            ImportRouteView(
                localeStore: localeStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
        case .exportData:
            ExportRouteView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                storageStore: storageStore,
                notificationStore: notificationStore
            )
        case .share:
            ShareRouteView(localeStore: localeStore)
        case .changeLog:
            ChangeLogView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                updateStore: updateStore
            )
        }
    }

    private func handleDroppedArchiveProviders(_ providers: [NSItemProvider]) -> Bool {
        guard let provider = providers.first(where: { $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) }) else {
            return false
        }
        provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
            let url: URL?
            if let data = item as? Data {
                url = URL(dataRepresentation: data, relativeTo: nil)
            } else if let direct = item as? URL {
                url = direct
            } else {
                url = nil
            }
            guard let url, url.pathExtension.caseInsensitiveCompare("data") == .orderedSame else {
                return
            }
            Task { @MainActor in
                storageStore.selectImportFile(url)
                router.navigateAndClearStack(to: .importData)
            }
        }
        return true
    }
}

private struct SidebarActionRow: View {
    let title: String
    let icon: CrossPasteIcon
    let selected: Bool
    let compact: Bool
    let tintColor: Color?
    var showBadge: Bool = false
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    private var rowHeight: CGFloat { compact ? 34 : 36 }
    private var iconSize: CGFloat { compact ? 16 : 18 }
    private var fontSize: CGFloat { compact ? 13 : 14 }

    private var foregroundColor: Color {
        if let tintColor { return tintColor }
        return selected ? theme.onPrimaryContainer : theme.onSurfaceVariant
    }

    private var backgroundColor: Color {
        if selected {
            return theme.primaryContainer
        }
        if isHovered {
            return theme.onSurface.opacity(0.06)
        }
        return Color.clear
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                ZStack(alignment: .topTrailing) {
                    CrossPasteIconView(icon, size: iconSize)
                        .foregroundStyle(foregroundColor)
                    if showBadge {
                        Circle()
                            .fill(theme.error)
                            .frame(width: 6, height: 6)
                            .offset(x: 2, y: -2)
                    }
                }

                Text(title)
                    .font(theme.font(size: fontSize, weight: selected ? .medium : .regular))
                    .foregroundStyle(foregroundColor)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12)
            .frame(maxWidth: .infinity)
            .frame(height: rowHeight)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(backgroundColor)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}
