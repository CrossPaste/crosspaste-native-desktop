import AppKit
import SwiftUI

public enum IMEKeyCommand: Equatable, Sendable {
    case moveUp
    case moveDown
    case moveLeft
    case moveRight
    case submit(primaryOnly: Bool)
    case cancel
}

/// Pure command router so IME composition protection can be unit-tested without an AppKit event loop.
public enum IMECommandRouter {
    public static func route(
        selector: Selector,
        hasMarkedText: Bool,
        shiftPressed: Bool,
        isTextEmpty: Bool = true
    ) -> IMEKeyCommand? {
        // Never intercept arrow keys, Return, or Escape while CJK/Japanese IME has active marked text.
        guard !hasMarkedText else { return nil }

        if selector == #selector(NSResponder.moveUp(_:)) {
            return .moveUp
        }
        if selector == #selector(NSResponder.moveDown(_:)) {
            return .moveDown
        }
        if isTextEmpty && selector == #selector(NSResponder.moveLeft(_:)) {
            return .moveLeft
        }
        if isTextEmpty && selector == #selector(NSResponder.moveRight(_:)) {
            return .moveRight
        }
        if selector == #selector(NSResponder.insertNewline(_:))
            || selector == #selector(NSResponder.insertLineBreak(_:))
        {
            return .submit(primaryOnly: shiftPressed)
        }
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            return .cancel
        }
        return nil
    }
}

/// AppKit-backed search text field that preserves CJK/Japanese IME composition and routes navigation
/// and paste keys directly to the history panel when no composition is active.
public struct IMESearchField: NSViewRepresentable {
    @Binding public var text: String
    public let placeholder: String
    public let focusToken: Int
    public let isFocused: Bool
    public let onFocusChanged: (Bool) -> Void
    public let onCaretAtEndChanged: (Bool) -> Void
    public let onCommand: (IMEKeyCommand) -> Void

    @Environment(\.crossPasteFontFamily) private var fontFamily

    public init(
        text: Binding<String>,
        placeholder: String = "Search clipboard history…",
        focusToken: Int,
        isFocused: Bool = false,
        onFocusChanged: @escaping (Bool) -> Void = { _ in },
        onCaretAtEndChanged: @escaping (Bool) -> Void = { _ in },
        onCommand: @escaping (IMEKeyCommand) -> Void
    ) {
        self._text = text
        self.placeholder = placeholder
        self.focusToken = focusToken
        self.isFocused = isFocused
        self.onFocusChanged = onFocusChanged
        self.onCaretAtEndChanged = onCaretAtEndChanged
        self.onCommand = onCommand
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    public func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField()
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: 15, weight: .regular)
        field.placeholderString = placeholder
        field.usesSingleLineMode = true
        field.lineBreakMode = .byTruncatingTail
        field.delegate = context.coordinator
        field.stringValue = text
        return field
    }

    public func updateNSView(_ nsView: NSTextField, context: Context) {
        context.coordinator.parent = self

        let desiredFont = CrossPasteFontResolver.nsFont(familyName: fontFamily, size: 15, weight: .regular)
        if nsView.font != desiredFont {
            nsView.font = desiredFont
        }

        if nsView.placeholderString != placeholder {
            nsView.placeholderString = placeholder
        }

        let isComposing = (nsView.currentEditor() as? NSTextView)?.hasMarkedText() ?? false
        if !isComposing && nsView.stringValue != text {
            nsView.stringValue = text
        }

        let tokenChanged = context.coordinator.lastFocusToken != focusToken
        let focusChanged = context.coordinator.lastDesiredFocus != isFocused
        if tokenChanged || focusChanged {
            context.coordinator.lastFocusToken = focusToken
            context.coordinator.lastDesiredFocus = isFocused
            DispatchQueue.main.async {
                guard let window = nsView.window else { return }
                if isFocused {
                    if window.firstResponder !== nsView.currentEditor() {
                        window.makeFirstResponder(nsView)
                    }
                    if let editor = nsView.currentEditor() as? NSTextView {
                        let end = (nsView.stringValue as NSString).length
                        editor.selectedRange = NSRange(location: end, length: 0)
                        context.coordinator.reportCaretState(editor)
                    }
                } else if window.firstResponder === nsView.currentEditor() || window.firstResponder === nsView {
                    window.makeFirstResponder(nil)
                }
            }
        }
    }

    public final class Coordinator: NSObject, NSTextFieldDelegate, NSTextViewDelegate {
        var parent: IMESearchField
        var lastFocusToken: Int = -1
        var lastDesiredFocus: Bool = false

        init(parent: IMESearchField) {
            self.parent = parent
        }

        func reportCaretState(_ textView: NSTextView) {
            let range = textView.selectedRange()
            let length = (textView.string as NSString).length
            let atEnd = range.length == 0 && range.location == length && !textView.hasMarkedText()
            parent.onCaretAtEndChanged(atEnd)
        }

        public func controlTextDidBeginEditing(_ obj: Notification) {
            parent.onFocusChanged(true)
            if let field = obj.object as? NSTextField,
               let editor = field.currentEditor() as? NSTextView
            {
                reportCaretState(editor)
            }
        }

        public func controlTextDidEndEditing(_ obj: Notification) {
            parent.onFocusChanged(false)
        }

        public func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else { return }
            let newValue = field.stringValue
            if parent.text != newValue {
                parent.text = newValue
            }
            if let editor = field.currentEditor() as? NSTextView {
                reportCaretState(editor)
            }
        }

        public func textViewDidChangeSelection(_ notification: Notification) {
            if let textView = notification.object as? NSTextView {
                reportCaretState(textView)
            }
        }

        public func control(
            _ control: NSControl,
            textView: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
            reportCaretState(textView)
            let shiftPressed = NSApp.currentEvent?.modifierFlags.contains(.shift) ?? false
            let isTextEmpty = textView.string.isEmpty
            guard let command = IMECommandRouter.route(
                selector: commandSelector,
                hasMarkedText: textView.hasMarkedText(),
                shiftPressed: shiftPressed,
                isTextEmpty: isTextEmpty
            ) else {
                return false
            }
            parent.onCommand(command)
            return true
        }
    }
}
