import AppKit
import CrossPasteFFI
import Foundation

/// Presents the type-filter dropdown as a native macOS `NSMenu` whose right edge aligns with the
/// search field's right edge.
@MainActor
public final class TypeFilterMenuPresenter: NSObject {
    private var onSelect: ((PasteKind?) -> Void)?

    public override init() {
        super.init()
    }

    public func buildMenu(
        selectedKind: PasteKind?,
        onSelect: @escaping (PasteKind?) -> Void
    ) -> NSMenu {
        self.onSelect = onSelect
        let menu = NSMenu(title: "Filter by type")
        menu.autoenablesItems = false
        let symbolConfig = NSImage.SymbolConfiguration(pointSize: 13, weight: .regular)

        for (index, choice) in SearchWindowMetrics.filterTypeChoices.enumerated() {
            let title = choice.map { SearchWindowMetrics.defaultTypeTitle(for: $0) } ?? "All"
            let item = NSMenuItem(
                title: title,
                action: #selector(handleMenuItem(_:)),
                keyEquivalent: ""
            )
            item.target = self
            item.tag = index
            item.state = (selectedKind == choice) ? .on : .off
            if let image = NSImage(
                systemSymbolName: SearchWindowMetrics.symbolName(for: choice),
                accessibilityDescription: title
            )?.withSymbolConfiguration(symbolConfig) {
                image.isTemplate = true
                item.image = image
            }
            menu.addItem(item)
        }
        return menu
    }

    /// Computes the `NSMenu.popUp(positioning: nil, at:in:)` origin in `view`'s coordinate space
    /// so the menu opens just below `searchFieldFrame` with its right edge aligned to
    /// `searchFieldFrame.maxX`.
    public static func popUpLocation(
        searchFieldFrame: CGRect,
        menuSize: NSSize,
        in view: NSView,
        verticalGap: CGFloat = 4
    ) -> NSPoint {
        let effectiveFrame: CGRect
        if searchFieldFrame.width > 0 && searchFieldFrame.height > 0 {
            effectiveFrame = searchFieldFrame
        } else {
            let fallbackWidth = min(600, max(360, view.bounds.width - 64))
            effectiveFrame = CGRect(
                x: (view.bounds.width - fallbackWidth) / 2,
                y: 12,
                width: fallbackWidth,
                height: 40
            )
        }

        let x = max(8, effectiveFrame.maxX - menuSize.width)
        let yFromTop = effectiveFrame.maxY + verticalGap
        let y = view.isFlipped ? yFromTop : (view.bounds.height - yFromTop)
        return NSPoint(x: x, y: y)
    }

    public func present(
        selectedKind: PasteKind?,
        searchFieldFrame: CGRect,
        in view: NSView,
        onSelect: @escaping (PasteKind?) -> Void
    ) {
        let menu = buildMenu(selectedKind: selectedKind, onSelect: onSelect)
        let location = Self.popUpLocation(
            searchFieldFrame: searchFieldFrame,
            menuSize: menu.size,
            in: view
        )
        menu.popUp(positioning: nil, at: location, in: view)
    }

    @objc private func handleMenuItem(_ sender: NSMenuItem) {
        let choices = SearchWindowMetrics.filterTypeChoices
        guard choices.indices.contains(sender.tag) else { return }
        onSelect?(choices[sender.tag])
    }
}
