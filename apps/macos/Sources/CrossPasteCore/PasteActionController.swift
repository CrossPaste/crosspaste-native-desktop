import AppKit
import ApplicationServices
import Carbon.HIToolbox
import CrossPasteFFI
import Foundation

public protocol AccessibilityPermissionChecking: Sendable {
    func isAccessibilityTrusted() -> Bool
}

public struct SystemAccessibilityChecker: AccessibilityPermissionChecking {
    public init() {}

    public func isAccessibilityTrusted() -> Bool {
        AXIsProcessTrusted()
    }
}

public protocol PasteKeystrokeDispatching: Sendable {
    func sendCommandV()
}

public struct SystemPasteKeystrokeDispatcher: PasteKeystrokeDispatching {
    public init() {}

    public func sendCommandV() {
        let source = CGEventSource(stateID: .combinedSessionState)
        let keyCode = CGKeyCode(kVK_ANSI_V)
        guard
            let keyDown = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: true),
            let keyUp = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: false)
        else {
            return
        }
        keyDown.flags = .maskCommand
        keyUp.flags = .maskCommand
        keyDown.post(tap: .cgAnnotatedSessionEventTap)
        keyUp.post(tap: .cgAnnotatedSessionEventTap)
    }
}

public enum PasteDispatchResult: Equatable, Sendable {
    case pastedAutomatically(pasteId: Int64)
    case copiedManualPasteRequired(pasteId: Int64)
    case failed(message: String)
}

/// Coordinates writing a selected paste via `AppHost.pasteSelected`, hiding the panel, restoring
/// focus to the previously active application, verifying that the captured target is actually
/// frontmost before posting `Cmd+V`, and degrading to clipboard-only copy when Accessibility
/// permission or target focus cannot be confirmed.
///
/// Only one paste operation may be in flight at a time so overlapping submissions cannot overwrite
/// each other's clipboard contents before the paste keystroke is dispatched.
@MainActor
public final class PasteActionController {
    public private(set) var isPasteInFlight: Bool = false

    private let workQueue = DispatchQueue(label: "com.crosspaste.macos.paste-action", qos: .userInitiated)
    private let permissionChecker: AccessibilityPermissionChecking
    private let keystrokeDispatcher: PasteKeystrokeDispatching
    private let focusRestoreDelay: Duration
    private let focusPollInterval: Duration
    private let focusRestoreTimeout: Duration

    public init(
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        keystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher(),
        focusRestoreDelay: Duration = .milliseconds(40),
        focusPollInterval: Duration = .milliseconds(15),
        focusRestoreTimeout: Duration = .milliseconds(250)
    ) {
        self.permissionChecker = permissionChecker
        self.keystrokeDispatcher = keystrokeDispatcher
        self.focusRestoreDelay = focusRestoreDelay
        self.focusPollInterval = focusPollInterval
        self.focusRestoreTimeout = focusRestoreTimeout
    }

    @discardableResult
    public func performPaste(
        pasteId: Int64,
        mode: PasteWriteMode,
        host: AppHostProtocol,
        onBeforeFocusRestore: @escaping @MainActor () -> Void,
        restoreFocus: @escaping @MainActor () -> Bool,
        isTargetFrontmost: @escaping @MainActor () -> Bool,
        onComplete: @escaping @MainActor (PasteDispatchResult) -> Void
    ) -> Bool {
        guard !isPasteInFlight else {
            return false
        }
        isPasteInFlight = true

        workQueue.async { [weak self, permissionChecker, keystrokeDispatcher] in
            do {
                let outcome = try host.pasteSelected(pasteId: pasteId, mode: mode)
                guard outcome.writtenToClipboard else {
                    Task { @MainActor [weak self] in
                        self?.isPasteInFlight = false
                        onComplete(.failed(message: "Failed to write item to clipboard."))
                    }
                    return
                }

                let canAutoPaste = outcome.readyToPaste && permissionChecker.isAccessibilityTrusted()

                Task { @MainActor [weak self] in
                    guard let self else { return }
                    onBeforeFocusRestore()
                    let activationRequested = restoreFocus()

                    guard canAutoPaste, activationRequested else {
                        self.isPasteInFlight = false
                        onComplete(.copiedManualPasteRequired(pasteId: pasteId))
                        return
                    }

                    let focused = await self.waitForTargetFocus(isTargetFrontmost: isTargetFrontmost)
                    guard focused else {
                        self.isPasteInFlight = false
                        onComplete(.copiedManualPasteRequired(pasteId: pasteId))
                        return
                    }

                    // Give the target app a brief settle moment, then re-verify it is still
                    // frontmost right before posting the session-wide Cmd+V event.
                    try? await Task.sleep(for: self.focusRestoreDelay)
                    guard isTargetFrontmost() else {
                        self.isPasteInFlight = false
                        onComplete(.copiedManualPasteRequired(pasteId: pasteId))
                        return
                    }

                    keystrokeDispatcher.sendCommandV()
                    self.isPasteInFlight = false
                    onComplete(.pastedAutomatically(pasteId: pasteId))
                }
            } catch let error as CrossPasteError {
                Task { @MainActor [weak self] in
                    self?.isPasteInFlight = false
                    onComplete(.failed(message: AppLifecycleController.describe(error)))
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.isPasteInFlight = false
                    onComplete(.failed(message: error.localizedDescription))
                }
            }
        }

        return true
    }

    private func waitForTargetFocus(isTargetFrontmost: @MainActor () -> Bool) async -> Bool {
        if isTargetFrontmost() {
            return true
        }
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: focusRestoreTimeout)
        while clock.now < deadline {
            try? await Task.sleep(for: focusPollInterval)
            if isTargetFrontmost() {
                return true
            }
        }
        return isTargetFrontmost()
    }

    public static func openAccessibilitySettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(url)
        }
    }
}
