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
    public let onCommand: (IMEKeyCommand) -> Void

    public init(
        text: Binding<String>,
        placeholder: String = "Search clipboard history…",
        focusToken: Int,
        onCommand: @escaping (IMEKeyCommand) -> Void
    ) {
        self._text = text
        self.placeholder = placeholder
        self.focusToken = focusToken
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
        field.font = NSFont.systemFont(ofSize: 15, weight: .regular)
        field.placeholderString = placeholder
        field.usesSingleLineMode = true
        field.lineBreakMode = .byTruncatingTail
        field.delegate = context.coordinator
        field.stringValue = text
        return field
    }

    public func updateNSView(_ nsView: NSTextField, context: Context) {
        context.coordinator.parent = self

        let isComposing = (nsView.currentEditor() as? NSTextView)?.hasMarkedText() ?? false
        if !isComposing && nsView.stringValue != text {
            nsView.stringValue = text
        }

        if context.coordinator.lastFocusToken != focusToken {
            context.coordinator.lastFocusToken = focusToken
            DispatchQueue.main.async {
                guard let window = nsView.window else { return }
                window.makeFirstResponder(nsView)
                if let editor = nsView.currentEditor() {
                    let end = (nsView.stringValue as NSString).length
                    editor.selectedRange = NSRange(location: end, length: 0)
                }
            }
        }
    }

    public final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: IMESearchField
        var lastFocusToken: Int = -1

        init(parent: IMESearchField) {
            self.parent = parent
        }

        public func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else { return }
            let newValue = field.stringValue
            if parent.text != newValue {
                parent.text = newValue
            }
        }

        public func control(
            _ control: NSControl,
            textView: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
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
