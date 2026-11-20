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
/// focus to the previously active application, and either sending `Cmd+V` (when Accessibility
/// permission is granted) or degrading to clipboard-only copy with a user-visible notice.
@MainActor
public final class PasteActionController {
    private let workQueue = DispatchQueue(label: "com.crosspaste.macos.paste-action", qos: .userInitiated)
    private let permissionChecker: AccessibilityPermissionChecking
    private let keystrokeDispatcher: PasteKeystrokeDispatching
    private let focusRestoreDelay: Duration

    public init(
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        keystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher(),
        focusRestoreDelay: Duration = .milliseconds(70)
    ) {
        self.permissionChecker = permissionChecker
        self.keystrokeDispatcher = keystrokeDispatcher
        self.focusRestoreDelay = focusRestoreDelay
    }

    public func performPaste(
        pasteId: Int64,
        mode: PasteWriteMode,
        host: AppHostProtocol,
        onBeforeFocusRestore: @escaping @MainActor () -> Void,
        restoreFocus: @escaping @MainActor () -> Void,
        onComplete: @escaping @MainActor (PasteDispatchResult) -> Void
    ) {
        workQueue.async { [permissionChecker, keystrokeDispatcher, focusRestoreDelay] in
            do {
                let outcome = try host.pasteSelected(pasteId: pasteId, mode: mode)
                guard outcome.writtenToClipboard else {
                    Task { @MainActor in
                        onComplete(.failed(message: "Failed to write item to clipboard."))
                    }
                    return
                }

                let canAutoPaste = outcome.readyToPaste && permissionChecker.isAccessibilityTrusted()

                Task { @MainActor in
                    onBeforeFocusRestore()
                    restoreFocus()

                    if canAutoPaste {
                        try? await Task.sleep(for: focusRestoreDelay)
                        keystrokeDispatcher.sendCommandV()
                        onComplete(.pastedAutomatically(pasteId: pasteId))
                    } else {
                        onComplete(.copiedManualPasteRequired(pasteId: pasteId))
                    }
                }
            } catch let error as CrossPasteError {
                Task { @MainActor in
                    onComplete(.failed(message: AppLifecycleController.describe(error)))
                }
            } catch {
                Task { @MainActor in
                    onComplete(.failed(message: error.localizedDescription))
                }
            }
        }
    }

    public static func openAccessibilitySettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(url)
        }
    }
}
