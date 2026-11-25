import AppKit
import CFNetwork
import CrossPasteFFI
import Foundation
import SwiftUI

/// Native macOS update checker matching Kotlin `UpdateMetadataFetcher.kt` & `DesktopAppUpdateService.kt`.
///
/// Uses `URLSession` (with macOS TLS and optional manual HTTP/SOCKS proxy from `SettingsSnapshot`)
/// to query `metadata.properties` first and fall back to `https://crosspaste.com/api/desktop.json`,
/// delegating version parsing and semver evaluation to Rust `crosspaste-ui-core`.
@MainActor
public final class UpdateCheckStore: ObservableObject {
    @Published public private(set) var isChecking: Bool = false
    @Published public private(set) var latestEvaluation: UpdateCheckEvaluation?
    @Published public var showUpdateDialog: Bool = false

    /// Called when an update is available and the shell should ensure the Main Window is visible.
    public var onRequestShowMainWindowForUpdate: (() -> Void)?
    /// Called when a user-initiated check finds no newer version (allows showing HUD if Main Window is hidden).
    public var onUserCheckUpToDate: ((String) -> Void)?

    private var dismissedVersion: String?

    public init() {}

    public func dismissDialog() {
        if let latest = latestEvaluation?.latestVersion {
            dismissedVersion = latest
        }
        showUpdateDialog = false
    }

    public func openReleasePage() {
        let urlString = latestEvaluation?.releaseUrl ?? updateEndpoints().releasesUrl
        if let url = URL(string: urlString) {
            NSWorkspace.shared.open(url)
        }
        showUpdateDialog = false
    }

    /// Triggers an update check. When `userInitiated` is true, reports `"no_new_version_available"`
    /// when already up to date, opens the update modal if a newer release is found, or falls back
    /// to opening the GitHub Releases page if both endpoints are unreachable.
    public func checkForUpdates(
        settings: SettingsSnapshot,
        localeStore: LocaleStore,
        notificationStore: NotificationStore,
        userInitiated: Bool
    ) {
        guard !isChecking else { return }
        isChecking = true

        let endpoints = updateEndpoints()
        let currentVersion = settings.appVersion
        let session = Self.makeSession(from: settings)

        Task { [weak self] in
            defer {
                session.finishTasksAndInvalidate()
            }
            let evaluation = await Self.fetchAndEvaluate(
                session: session,
                endpoints: endpoints,
                currentVersion: currentVersion
            )

            await MainActor.run { [weak self] in
                guard let self else { return }
                self.isChecking = false

                guard let evaluation else {
                    if userInitiated {
                        if let url = URL(string: endpoints.releasesUrl) {
                            NSWorkspace.shared.open(url)
                        }
                    }
                    return
                }

                self.latestEvaluation = evaluation
                if evaluation.hasUpdate {
                    if userInitiated || self.dismissedVersion != evaluation.latestVersion {
                        self.showUpdateDialog = true
                        self.onRequestShowMainWindowForUpdate?()
                    }
                } else if userInitiated {
                    let upToDateText = localeStore.t("no_new_version_available")
                    notificationStore.pushLocal(
                        title: upToDateText,
                        messageType: .info,
                        durationMs: 3_000
                    )
                    self.onUserCheckUpToDate?(upToDateText)
                }
            }
        }
    }

    /// Builds an ephemeral `URLSession` honoring manual HTTP/SOCKS proxy settings.
    public nonisolated static func makeSession(from settings: SettingsSnapshot) -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 10
        config.timeoutIntervalForResource = 15
        config.requestCachePolicy = .reloadIgnoringLocalCacheData

        if settings.useManualProxy {
            let host = settings.proxyHost.trimmingCharacters(in: .whitespacesAndNewlines)
            if !host.isEmpty, let port = Int(settings.proxyPort.trimmingCharacters(in: .whitespacesAndNewlines)), port > 0, port <= 65535 {
                if settings.proxyType.uppercased() == "SOCKS" {
                    config.connectionProxyDictionary = [
                        kCFNetworkProxiesSOCKSEnable as String: true,
                        kCFNetworkProxiesSOCKSProxy as String: host,
                        kCFNetworkProxiesSOCKSPort as String: port,
                    ]
                } else {
                    config.connectionProxyDictionary = [
                        kCFNetworkProxiesHTTPEnable as String: true,
                        kCFNetworkProxiesHTTPProxy as String: host,
                        kCFNetworkProxiesHTTPPort as String: port,
                        kCFNetworkProxiesHTTPSEnable as String: true,
                        kCFNetworkProxiesHTTPSProxy as String: host,
                        kCFNetworkProxiesHTTPSPort as String: port,
                    ]
                }
            }
        }
        return URLSession(configuration: config)
    }

    private nonisolated static func fetchAndEvaluate(
        session: URLSession,
        endpoints: UpdateEndpoints,
        currentVersion: String
    ) async -> UpdateCheckEvaluation? {
        if let body = await fetchText(session: session, urlString: endpoints.metadataPropertiesUrl),
           let eval = evaluateUpdateMetadataProperties(currentVersion: currentVersion, body: body)
        {
            return eval
        }
        if let body = await fetchText(session: session, urlString: endpoints.versionApiUrl),
           let eval = evaluateUpdateVersionJson(currentVersion: currentVersion, body: body)
        {
            return eval
        }
        return nil
    }

    private nonisolated static func fetchText(session: URLSession, urlString: String) async -> String? {
        guard let url = URL(string: urlString) else { return nil }
        do {
            let (data, response) = try await session.data(from: url)
            guard let http = response as? HTTPURLResponse,
                  (200 ... 299).contains(http.statusCode),
                  data.count <= 256 * 1024
            else {
                return nil
            }
            return String(data: data, encoding: .utf8)
        } catch {
            return nil
        }
    }
}

/// Modal dialog displayed over the Main Window when a newer release is available.
public struct UpdateAvailableModalOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var updateStore: UpdateCheckStore

    @Environment(\.crossPasteTheme) private var theme

    public init(localeStore: LocaleStore, updateStore: UpdateCheckStore) {
        self.localeStore = localeStore
        self.updateStore = updateStore
    }

    public var body: some View {
        if updateStore.showUpdateDialog, let eval = updateStore.latestEvaluation, eval.hasUpdate {
            ZStack {
                Color.black.opacity(theme.isDark ? 0.45 : 0.25)
                    .ignoresSafeArea()
                    .onTapGesture {
                        updateStore.dismissDialog()
                    }

                VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                    Text("\(localeStore.t("update_available")) v\(eval.latestVersion)")
                        .font(theme.font(size: 18, weight: .semibold))
                        .foregroundStyle(theme.onSurface)

                    Text(localeStore.t("update_available_dialog_desc"))
                        .font(theme.font(size: 13, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)

                    HStack(spacing: CrossPasteUISize.tiny) {
                        Spacer()
                        CrossPasteDialogButton(
                            title: localeStore.t("later"),
                            type: .text
                        ) {
                            updateStore.dismissDialog()
                        }
                        CrossPasteDialogButton(
                            title: localeStore.t("update_download"),
                            type: .filled
                        ) {
                            updateStore.openReleasePage()
                        }
                    }
                }
                .padding(CrossPasteUISize.xLarge)
                .frame(width: 360)
                .background(theme.sectionCardBackground)
                .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 16, style: .continuous)
                        .stroke(theme.outlineVariant, lineWidth: 1)
                )
                .shadow(color: Color.black.opacity(theme.isDark ? 0.5 : 0.18), radius: 20, x: 0, y: 8)
            }
            .transition(.opacity)
        }
    }
}
