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
    func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags)
}

public extension PasteKeystrokeDispatching {
    func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags) {
        sendCommandV()
    }
}

public struct SystemPasteKeystrokeDispatcher: PasteKeystrokeDispatching {
    public init() {}

    public func sendCommandV() {
        sendPasteKeystroke(keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand)
    }

    public func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags) {
        let source = CGEventSource(stateID: .combinedSessionState)
        guard
            let keyDown = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: true),
            let keyUp = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: false)
        else {
            return
        }
        keyDown.flags = flags
        keyUp.flags = flags
        keyDown.post(tap: .cgAnnotatedSessionEventTap)
        keyUp.post(tap: .cgAnnotatedSessionEventTap)
    }
}

/// Waits until no hardware modifier keys (`⌃`, `⌥`, `⇧`, `⌘`) are held down, then waits a brief
/// delivery settle window (50 ms), matching Kotlin `DesktopShortcutKeysListener.awaitKeysReleased`.
/// Prevents held shortcut modifiers from merging into a simulated paste keystroke.
public enum ShortcutKeyReleaseWaiter {
    public static let trackedModifierFlags: CGEventFlags = [
        .maskShift,
        .maskControl,
        .maskAlternate,
        .maskCommand,
    ]

    public static func waitUntilModifiersReleased(
        timeout: Duration = .milliseconds(500),
        pollInterval: Duration = .milliseconds(15),
        deliveryDelay: Duration = .milliseconds(50),
        readFlags: @Sendable () -> CGEventFlags = {
            CGEventSource.flagsState(.hidSystemState)
        }
    ) async {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: timeout)
        while !readFlags().intersection(trackedModifierFlags).isEmpty && clock.now < deadline {
            try? await Task.sleep(for: pollInterval)
        }
        if deliveryDelay > .zero {
            try? await Task.sleep(for: deliveryDelay)
        }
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
    private let sequentialPasteInterval: Duration
    private var activePasteTask: Task<Void, Never>?
    private var activePasteToken: UInt64 = 0

    public init(
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        keystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher(),
        focusRestoreDelay: Duration = .milliseconds(40),
        focusPollInterval: Duration = .milliseconds(15),
        focusRestoreTimeout: Duration = .milliseconds(250),
        sequentialPasteInterval: Duration = .milliseconds(1000)
    ) {
        self.permissionChecker = permissionChecker
        self.keystrokeDispatcher = keystrokeDispatcher
        self.focusRestoreDelay = focusRestoreDelay
        self.focusPollInterval = focusPollInterval
        self.focusRestoreTimeout = focusRestoreTimeout
        self.sequentialPasteInterval = sequentialPasteInterval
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
        performSequentialPaste(
            pasteIds: [pasteId],
            mode: mode,
            host: host,
            onBeforeFocusRestore: onBeforeFocusRestore,
            restoreFocus: restoreFocus,
            isTargetFrontmost: isTargetFrontmost,
            onComplete: onComplete
        )
    }

    /// Cancels any in-flight sequential paste batch (for example when the user reopens the Search
    /// Window to start a new selection/paste) so remaining queued items stop immediately.
    public func cancelPendingSequence() {
        activePasteToken &+= 1
        activePasteTask?.cancel()
        activePasteTask = nil
        isPasteInFlight = false
    }

    /// Pastes one or more selected items in order into the previously active application,
    /// matching Kotlin `MacAppWindowManager.hideSearchWindowAndPaste(size, preparePaste)`:
    /// writes item 0, hides the search window and activates the previous app, pastes item 0,
    /// and then pastes each remaining item after `sequentialPasteInterval` (1000 ms).
    @discardableResult
    public func performSequentialPaste(
        pasteIds: [Int64],
        mode: PasteWriteMode,
        host: AppHostProtocol,
        onBeforeFocusRestore: @escaping @MainActor () -> Void,
        restoreFocus: @escaping @MainActor () -> Bool,
        isTargetFrontmost: @escaping @MainActor () -> Bool,
        onComplete: @escaping @MainActor (PasteDispatchResult) -> Void
    ) -> Bool {
        guard !isPasteInFlight, let firstId = pasteIds.first else {
            return false
        }
        isPasteInFlight = true
        activePasteToken &+= 1
        let token = activePasteToken

        activePasteTask = Task { @MainActor [weak self, permissionChecker, keystrokeDispatcher] in
            guard let self else { return }

            @MainActor
            func finish(_ result: PasteDispatchResult) {
                guard self.activePasteToken == token else { return }
                self.activePasteTask = nil
                self.isPasteInFlight = false
                onComplete(result)
            }

            let firstResult = await self.writePasteOffMain(pasteId: firstId, mode: mode, host: host)
            guard self.activePasteToken == token, !Task.isCancelled else { return }

            let firstOutcome: PasteWriteOutcome
            switch firstResult {
            case let .success(outcome):
                guard outcome.writtenToClipboard else {
                    finish(.failed(message: "Failed to write item to clipboard."))
                    return
                }
                firstOutcome = outcome
            case let .failure(error):
                if let cpError = error as? CrossPasteError {
                    finish(.failed(message: AppLifecycleController.describe(cpError)))
                } else {
                    finish(.failed(message: error.localizedDescription))
                }
                return
            }

            let canAutoPaste = firstOutcome.readyToPaste && permissionChecker.isAccessibilityTrusted()

            onBeforeFocusRestore()
            let activationRequested = restoreFocus()

            guard canAutoPaste, activationRequested else {
                finish(.copiedManualPasteRequired(pasteId: firstId))
                return
            }

            let focused = await self.waitForTargetFocus(isTargetFrontmost: isTargetFrontmost)
            guard self.activePasteToken == token, !Task.isCancelled else { return }
            guard focused else {
                finish(.copiedManualPasteRequired(pasteId: firstId))
                return
            }

            // Give the target app a brief settle moment, then re-verify it is still
            // frontmost right before posting the session-wide Cmd+V event.
            try? await Task.sleep(for: self.focusRestoreDelay)
            guard self.activePasteToken == token, !Task.isCancelled else { return }
            guard isTargetFrontmost() else {
                finish(.copiedManualPasteRequired(pasteId: firstId))
                return
            }

            keystrokeDispatcher.sendCommandV()
            var lastPastedId = firstId

            if pasteIds.count > 1 {
                for nextId in pasteIds.dropFirst() {
                    try? await Task.sleep(for: self.sequentialPasteInterval)
                    guard self.activePasteToken == token, !Task.isCancelled else { return }
                    guard isTargetFrontmost() else {
                        finish(.pastedAutomatically(pasteId: lastPastedId))
                        return
                    }
                    let nextResult = await self.writePasteOffMain(pasteId: nextId, mode: mode, host: host)
                    guard self.activePasteToken == token, !Task.isCancelled else { return }
                    guard case let .success(outcome) = nextResult,
                          outcome.writtenToClipboard,
                          outcome.readyToPaste
                    else {
                        continue
                    }
                    guard isTargetFrontmost() else {
                        finish(.copiedManualPasteRequired(pasteId: nextId))
                        return
                    }
                    keystrokeDispatcher.sendCommandV()
                    lastPastedId = nextId
                }
            }

            finish(.pastedAutomatically(pasteId: lastPastedId))
        }

        return true
    }

    private func writePasteOffMain(
        pasteId: Int64,
        mode: PasteWriteMode,
        host: AppHostProtocol
    ) async -> Result<PasteWriteOutcome, Error> {
        await withCheckedContinuation { continuation in
            workQueue.async {
                do {
                    let outcome = try host.pasteSelected(pasteId: pasteId, mode: mode)
                    continuation.resume(returning: .success(outcome))
                } catch {
                    continuation.resume(returning: .failure(error))
                }
            }
        }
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
