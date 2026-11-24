import CrossPasteFFI
import Foundation
import SwiftUI

/// Exact metrics matching Kotlin `TokenView.kt` and `DesktopAppSize.kt`.
public enum TokenViewMetrics {
    /// Kotlin `DesktopAppSize.tokenViewWidth = 320.dp`.
    public static let cardWidth: CGFloat = 320
    /// Kotlin `MaterialTheme.shapes.large = 16.dp`.
    public static let cardCornerRadius: CGFloat = 16
    /// Kotlin `TokenDisplayBox`: `xxxLarge = 36.dp`, `xxxxLarge = 48.dp`.
    public static let digitBoxWidth: CGFloat = CrossPasteUISize.xxxLarge
    public static let digitBoxHeight: CGFloat = CrossPasteUISize.xxxxLarge
    /// Kotlin `MaterialTheme.shapes.medium = 12.dp`.
    public static let digitBoxCornerRadius: CGFloat = 12
    /// Kotlin `Arrangement.spacedBy(small)` (`14.dp`).
    public static let digitBoxSpacing: CGFloat = CrossPasteUISize.small
    /// Kotlin `LinearProgressIndicator`: `fillMaxWidth(0.9f).height(tiny2X)` (`6.dp`).
    public static let progressBarWidthRatio: CGFloat = 0.9
    public static let progressBarHeight: CGFloat = CrossPasteUISize.tiny2X
    /// Top inset below the macOS 28pt `fullSizeContentView` titlebar drag strip so the card's
    /// top-trailing close button is never intercepted by AppKit window dragging.
    public static let topTitlebarOffset: CGFloat = 36
    /// Padding around scrollable multi-card stacks so drop shadows fade completely without clipping.
    public static let shadowBleedingPadding: CGFloat = 28
}

// MARK: - Token Popup Overlay (`TokenView.kt` + `PairingV3TokenCards.kt` 1:1 parity)

private struct TokenCardStackHeightKey: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

/// Top-centered floating stack of incoming Pairing v3 acceptor PIN cards inside the Main Window.
public struct TokenPopupOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var devicesStore: DevicesStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var measuredStackHeight: CGFloat = 0

    public init(localeStore: LocaleStore, devicesStore: DevicesStore) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
    }

    private var visibleSessions: [PairingSessionViewModel] {
        PairingTokenCardLogic.visibleTokenCardSessions(from: devicesStore.snapshot.pairingSessions)
    }

    private var cardStack: some View {
        VStack(spacing: CrossPasteUISize.tiny) {
            ForEach(visibleSessions, id: \.sessionId) { session in
                PairingV3SessionTokenCard(
                    localeStore: localeStore,
                    session: session
                ) {
                    Task {
                        if session.state.isTerminal {
                            _ = await devicesStore.pairingV3Dismiss(sessionId: session.sessionId)
                        } else {
                            _ = await devicesStore.pairingV3Reject(sessionId: session.sessionId)
                        }
                    }
                }
                .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
    }

    public var body: some View {
        Group {
            if visibleSessions.count == 1 {
                // Single card (common case): render directly without a ScrollView so drop shadows
                // feather naturally with zero rectangular viewport clipping.
                cardStack
                    .padding(.top, TokenViewMetrics.topTitlebarOffset + CrossPasteUISize.tiny)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    .transition(.opacity)
            } else if visibleSessions.count > 1 {
                GeometryReader { proxy in
                    let shadowPad = TokenViewMetrics.shadowBleedingPadding
                    let topPadding = max(0, TokenViewMetrics.topTitlebarOffset + CrossPasteUISize.tiny - shadowPad)
                    let maxStackHeight = max(
                        220,
                        proxy.size.height - topPadding - CrossPasteUISize.tiny
                    )
                    let viewportHeight = measuredStackHeight > 0
                        ? min(measuredStackHeight, maxStackHeight)
                        : maxStackHeight
                    ScrollView(.vertical, showsIndicators: false) {
                        cardStack
                            .padding(shadowPad)
                            .background(
                                GeometryReader { contentGeo in
                                    Color.clear.preference(
                                        key: TokenCardStackHeightKey.self,
                                        value: contentGeo.size.height
                                    )
                                }
                            )
                    }
                    .onPreferenceChange(TokenCardStackHeightKey.self) { height in
                        if abs(height - measuredStackHeight) > 0.5 {
                            measuredStackHeight = height
                        }
                    }
                    .frame(
                        width: TokenViewMetrics.cardWidth + shadowPad * 2,
                        height: viewportHeight,
                        alignment: .top
                    )
                    .padding(.top, topPadding)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                }
                .transition(.opacity)
            }
        }
        .animation(.easeInOut(duration: 0.2), value: visibleSessions.map(\.sessionId))
        .onChange(of: visibleSessions.count) { _, count in
            if count <= 1 {
                measuredStackHeight = 0
            }
        }
        .allowsHitTesting(!visibleSessions.isEmpty)
        .zIndex(70)
    }
}

/// Renders one Pairing v3 acceptor session card (1:1 port of Kotlin `PairingV3SessionTokenCard`).
struct PairingV3SessionTokenCard: View {
    @ObservedObject var localeStore: LocaleStore
    let session: PairingSessionViewModel
    let onClose: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    private var hasVisiblePin: Bool {
        session.state == .pinAvailable && session.pin != nil
    }

    private var displayName: String {
        let trimmed = session.peerDisplayName.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? session.peerAppInstanceId : trimmed
    }

    private var fingerprintText: String? {
        guard !session.peerKeyFingerprintDisplay.isEmpty else { return nil }
        return localeStore.t(
            "pairing_v3_key_fingerprint",
            ["fingerprint": session.peerKeyFingerprintDisplay]
        )
    }

    private var closeHelpText: String {
        localeStore.t(session.state.isTerminal ? "pairing_v3_dismiss" : "pairing_v3_reject")
    }

    private var statusColor: Color {
        switch session.state {
        case .trusted:
            return theme.primary
        case .rejected, .cancelled, .expired, .failed:
            return theme.error
        case .intentReceived, .pinAvailable, .pakeNegotiating, .peerConfirmed, .committing:
            return theme.onSurfaceVariant
        }
    }

    var body: some View {
        if hasVisiblePin {
            TimelineView(.periodic(from: .now, by: 0.25)) { timeline in
                let nowMillis = Int64((timeline.date.timeIntervalSince1970 * 1000.0).rounded())
                let secondsRemaining = PairingTokenCardLogic.secondsUntil(
                    expiresAt: session.pinExpiresAt,
                    nowEpochMillis: nowMillis
                )
                let progress = PairingTokenCardLogic.pinProgress(secondsRemaining: secondsRemaining)
                let digits = session.pin.map { $0.map(String.init) }
                TokenPopupCard(
                    title: localeStore.t("pairing_code"),
                    token: digits,
                    progress: progress,
                    deviceDisplayName: displayName,
                    statusText: fingerprintText,
                    stateText: localeStore.t("pairing_v3_expires_in", ["seconds": String(secondsRemaining)]),
                    stateColor: statusColor,
                    closeHelpText: closeHelpText,
                    onClose: onClose
                )
            }
        } else {
            TokenPopupCard(
                title: localeStore.t("pairing_code"),
                token: nil,
                progress: 0,
                deviceDisplayName: displayName,
                statusText: fingerprintText,
                stateText: localeStore.t(session.state.copyKey),
                stateColor: statusColor,
                closeHelpText: closeHelpText,
                onClose: onClose
            )
        }
    }
}

/// 1:1 port of Kotlin `TokenPopupCard` + `OTPCodeBox` + `TokenDisplayBox` (`TokenView.kt`).
public struct TokenPopupCard: View {
    public let title: String
    public let token: [String]?
    public let progress: Double
    public var deviceDisplayName: String?
    public var statusText: String?
    public var stateText: String?
    public var stateColor: Color?
    public var closeHelpText: String
    public let onClose: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isCloseHovered = false

    public init(
        title: String,
        token: [String]?,
        progress: Double,
        deviceDisplayName: String? = nil,
        statusText: String? = nil,
        stateText: String? = nil,
        stateColor: Color? = nil,
        closeHelpText: String = "Close",
        onClose: @escaping () -> Void
    ) {
        self.title = title
        self.token = token
        self.progress = progress
        self.deviceDisplayName = deviceDisplayName
        self.statusText = statusText
        self.stateText = stateText
        self.stateColor = stateColor
        self.closeHelpText = closeHelpText
        self.onClose = onClose
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: TokenViewMetrics.cardCornerRadius, style: .continuous)

        VStack(spacing: 0) {
            // Header row: centered title + trailing close button (`TokenView.kt` lines 222-246)
            ZStack {
                Text(title)
                    .font(theme.font(size: 22, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineLimit(1)
                    .padding(.horizontal, 36)

                HStack {
                    Spacer()
                    Button(action: onClose) {
                        CrossPasteIconView(.close, size: CrossPasteUISize.medium)
                            .foregroundStyle(isCloseHovered ? theme.onSurface : theme.onSurfaceVariant)
                            .frame(width: 32, height: 32)
                            .background(
                                Circle()
                                    .fill(isCloseHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                            )
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .help(closeHelpText)
                    .accessibilityLabel(closeHelpText)
                    .onHover { hovered in
                        withAnimation(.easeInOut(duration: 0.12)) {
                            isCloseHovered = hovered
                        }
                    }
                }
            }
            .padding(.top, CrossPasteUISize.small)
            .padding(.leading, CrossPasteUISize.small2X)
            .padding(.trailing, CrossPasteUISize.tiny)

            if let deviceDisplayName, !deviceDisplayName.isEmpty {
                Text(deviceDisplayName)
                    .font(theme.font(size: 16, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .padding(.horizontal, CrossPasteUISize.small2X)
                    .padding(.top, 2)
            }

            if let statusText, !statusText.isEmpty {
                Text(statusText)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, CrossPasteUISize.small2X)
                    .padding(.top, 2)
            }

            if let stateText, !stateText.isEmpty {
                Text(stateText)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(stateColor ?? theme.onSurfaceVariant)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, CrossPasteUISize.small2X)
                    .padding(.top, 2)
            }

            if let token {
                OTPCodeBox(token: token, progress: progress)
            }
        }
        .padding(.bottom, CrossPasteUISize.small2X)
        .frame(width: TokenViewMetrics.cardWidth)
        .background(
            shape
                .fill(theme.surfaceContainer)
                .shadow(
                    color: Color.black.opacity(theme.isDark ? 0.45 : 0.14),
                    radius: 12,
                    x: 0,
                    y: 4
                )
        )
        .overlay(
            shape.stroke(
                theme.outlineVariant.opacity(theme.isDark ? 0.55 : 0.35),
                lineWidth: 1
            )
        )
    }
}

private struct OTPCodeBox: View {
    let token: [String]
    let progress: Double

    @Environment(\.crossPasteTheme) private var theme

    private var clampedProgress: CGFloat {
        CGFloat(min(1.0, max(0.0, progress)))
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: TokenViewMetrics.digitBoxSpacing) {
                ForEach(Array(token.enumerated()), id: \.offset) { _, char in
                    TokenDisplayBox(char: char)
                }
            }
            .padding(.vertical, CrossPasteUISize.small2X)

            Spacer()
                .frame(height: CrossPasteUISize.small)

            // Linear progress bar (`fillMaxWidth(0.9f).height(6.dp)`)
            GeometryReader { geo in
                let barWidth = geo.size.width * TokenViewMetrics.progressBarWidthRatio
                ZStack(alignment: .leading) {
                    Capsule()
                        .fill(theme.surfaceVariant)
                        .frame(width: barWidth, height: TokenViewMetrics.progressBarHeight)

                    Capsule()
                        .fill(theme.primary)
                        .frame(
                            width: barWidth * clampedProgress,
                            height: TokenViewMetrics.progressBarHeight
                        )
                        .animation(.linear(duration: 0.25), value: clampedProgress)
                }
                .frame(maxWidth: .infinity, alignment: .center)
            }
            .frame(height: TokenViewMetrics.progressBarHeight)
        }
        .padding(.horizontal, CrossPasteUISize.small2X)
    }
}

private struct TokenDisplayBox: View {
    let char: String

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(
            cornerRadius: TokenViewMetrics.digitBoxCornerRadius,
            style: .continuous
        )
        Text(char)
            .font(.system(size: 28, weight: .regular, design: .monospaced))
            .foregroundStyle(theme.primary)
            .frame(
                width: TokenViewMetrics.digitBoxWidth,
                height: TokenViewMetrics.digitBoxHeight
            )
            .background(theme.surfaceContainerHighest)
            .clipShape(shape)
            .overlay(
                shape.stroke(
                    theme.primary.opacity(0.5),
                    lineWidth: CrossPasteUISize.tiny5X
                )
            )
    }
}

// MARK: - Pairing Code Sidebar Screen (`PairingCodeContentView.kt` parity)

/// Pairing Code screen that arms and renews the local Pairing v3 acceptance window while visible
/// (clearing any proof-failure lock) and exposes the `allow_remote_show_pairing_code` setting.
public struct PairingCodePageView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var devicesStore: DevicesStore
    public var isWindowVisible: Bool
    public var allowLocalPairingAcceptance: Bool

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        devicesStore: DevicesStore,
        isWindowVisible: Bool = true,
        allowLocalPairingAcceptance: Bool = true
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.devicesStore = devicesStore
        self.isWindowVisible = isWindowVisible
        self.allowLocalPairingAcceptance = allowLocalPairingAcceptance
    }

    private var shouldActivateLocalAcceptance: Bool {
        isWindowVisible && allowLocalPairingAcceptance
    }

    public var body: some View {
        let localDevice = devicesStore.snapshot.localDevice
        let isLocked = devicesStore.snapshot.acceptanceLocked
        let cardShape = RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)

        MainWindowScrollView {
            VStack(spacing: 0) {
                VStack(spacing: 0) {
                    ZStack {
                        RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
                            .fill(theme.primaryContainer)
                            .frame(width: CrossPasteUISize.xxxxLarge, height: CrossPasteUISize.xxxxLarge)

                        CrossPasteIconView(.vpnKey, size: CrossPasteUISize.xxLarge)
                            .foregroundStyle(theme.onPrimaryContainer)
                    }

                    Spacer().frame(height: CrossPasteUISize.medium)

                    if isLocked {
                        Text(localeStore.t("pairing_v3_window_locked"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onErrorContainer)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, CrossPasteUISize.medium)
                            .padding(.vertical, CrossPasteUISize.small2X)
                            .frame(maxWidth: .infinity)
                            .background(theme.errorContainer)
                            .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous))

                        Spacer().frame(height: CrossPasteUISize.medium)
                    }

                    Text(localeStore.t("pairing_code"))
                        .font(theme.font(size: 22, weight: .bold))
                        .foregroundStyle(theme.onSurface)
                        .multilineTextAlignment(.center)

                    Spacer().frame(height: CrossPasteUISize.tiny)

                    Text(localeStore.t("pairing_v3_waiting"))
                        .font(theme.font(size: 13, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .multilineTextAlignment(.center)

                    Spacer().frame(height: CrossPasteUISize.large2X)

                    // Local device identity summary card so the user can recognize this machine from mobile/peer.
                    VStack(spacing: CrossPasteUISize.tiny) {
                        HStack(spacing: CrossPasteUISize.small2X) {
                            CrossPasteIconView(localDevice.platformKind.icon, size: CrossPasteUISize.large2X)
                                .foregroundStyle(theme.primary)
                            Text(localDevice.deviceName)
                                .font(theme.font(size: 15, weight: .semibold))
                                .foregroundStyle(theme.onSurface)
                                .lineLimit(1)
                        }

                        if localDevice.port > 0 {
                            Text("\(localeStore.t("port")): \(localDevice.port)")
                                .font(theme.font(size: 12, weight: .regular).monospacedDigit())
                                .foregroundStyle(theme.onSurfaceVariant)
                        }
                    }
                    .padding(.horizontal, CrossPasteUISize.large2X)
                    .padding(.vertical, CrossPasteUISize.medium)
                    .frame(maxWidth: .infinity)
                    .background(theme.contentBackground)
                    .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
                            .stroke(theme.outlineVariant.opacity(0.6), lineWidth: 1)
                    )

                    Spacer().frame(height: CrossPasteUISize.medium)

                    HStack(spacing: CrossPasteUISize.tiny3X) {
                        CrossPasteIconView(.verifiedUser, size: CrossPasteUISize.medium)
                            .foregroundStyle(theme.successColor)
                        Text(localeStore.t("qr_security_protection"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                    }

                    Spacer().frame(height: CrossPasteUISize.large2X)

                    // `allow_remote_show_pairing_code` toggle (`PairingCodeContentView.kt` lines 237-242)
                    HStack(spacing: CrossPasteUISize.medium) {
                        Text(localeStore.t("allow_remote_show_pairing_code"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                            .fixedSize(horizontal: false, vertical: true)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        Toggle(
                            "",
                            isOn: Binding(
                                get: { settingsStore.snapshot.enableRemoteShowPairingCode },
                                set: { next in
                                    settingsStore.update(SettingsPatch(enableRemoteShowPairingCode: next))
                                }
                            )
                        )
                        .toggleStyle(.switch)
                        .labelsHidden()
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, CrossPasteUISize.small2X)
                    .background(theme.contentBackground)
                    .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous))
                }
                .padding(.horizontal, CrossPasteUISize.xxLarge)
                .padding(.vertical, CrossPasteUISize.xLarge)
                .frame(maxWidth: .infinity)
                .background(theme.sectionCardBackground)
                .clipShape(cardShape)
                .overlay(
                    cardShape.stroke(theme.sectionCardBorder, lineWidth: 1)
                )
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        // Mirrors Kotlin `PairingV3AcceptanceWindowEffect`:
        // Local open only while the page and host window are visible from a local user gesture
        // (clears lock + resets failure budget), renew every half-window via `DevicesStore`,
        // and close on hide/leave.
        .onAppear {
            devicesStore.setLocalPairingAcceptanceActive(shouldActivateLocalAcceptance)
        }
        .onChange(of: shouldActivateLocalAcceptance) { _, active in
            devicesStore.setLocalPairingAcceptanceActive(active)
        }
        .onDisappear {
            devicesStore.setLocalPairingAcceptanceActive(false)
        }
    }
}
