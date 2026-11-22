import AppKit
import CrossPasteFFI
import Foundation

/// Presents the type-filter dropdown as a native macOS `NSMenu` whose right edge aligns with the
/// search field's right edge. Uses accent-colored icon + semibold accent text (without a checkmark
/// column) to indicate the active filter, flipping to white when highlighted for contrast.
@MainActor
public final class TypeFilterMenuPresenter: NSObject, NSMenuDelegate {
    private var onSelect: ((PasteKind?) -> Void)?
    private var selectedItemIndex: Int?
    private weak var selectedMenuItem: NSMenuItem?

    public override init() {
        super.init()
    }

    public func buildMenu(
        selectedKind: PasteKind?,
        onSelect: @escaping (PasteKind?) -> Void
    ) -> NSMenu {
        self.onSelect = onSelect
        self.selectedItemIndex = SearchWindowMetrics.filterTypeChoices.firstIndex(of: selectedKind)
        self.selectedMenuItem = nil

        let menu = NSMenu(title: "Filter by type")
        menu.autoenablesItems = false
        menu.showsStateColumn = false
        menu.delegate = self

        let regularSymbolConfig = NSImage.SymbolConfiguration(pointSize: 13, weight: .regular)

        for (index, choice) in SearchWindowMetrics.filterTypeChoices.enumerated() {
            let title = choice.map { SearchWindowMetrics.defaultTypeTitle(for: $0) } ?? "All"
            let item = NSMenuItem(
                title: title,
                action: #selector(handleMenuItem(_:)),
                keyEquivalent: ""
            )
            item.target = self
            item.tag = index
            // Keep `.on` on the active filter for AppKit accessibility (`AXMenuItemMarkChar`)
            // while `showsStateColumn = false` keeps the visual checkmark gutter hidden.
            item.state = (selectedKind == choice) ? .on : .off

            if selectedKind == choice {
                self.selectedMenuItem = item
                applySelectedAppearance(to: item, choice: choice, title: title, isHighlighted: false)
            } else if let image = NSImage(
                systemSymbolName: SearchWindowMetrics.symbolName(for: choice),
                accessibilityDescription: title
            )?.withSymbolConfiguration(regularSymbolConfig) {
                image.isTemplate = true
                item.image = image
            }

            menu.addItem(item)
        }
        return menu
    }

    private func applySelectedAppearance(
        to item: NSMenuItem,
        choice: PasteKind?,
        title: String,
        isHighlighted: Bool
    ) {
        let fontSize = NSFont.menuFont(ofSize: 0).pointSize
        let font = NSFont.systemFont(ofSize: fontSize, weight: .semibold)
        let textColor: NSColor = isHighlighted ? .selectedMenuItemTextColor : .controlAccentColor
        item.attributedTitle = NSAttributedString(
            string: title,
            attributes: [
                .font: font,
                .foregroundColor: textColor,
            ]
        )

        let baseConfig = NSImage.SymbolConfiguration(pointSize: 13, weight: .semibold)
        if isHighlighted {
            if let image = NSImage(
                systemSymbolName: SearchWindowMetrics.symbolName(for: choice),
                accessibilityDescription: title
            )?.withSymbolConfiguration(baseConfig) {
                image.isTemplate = true
                item.image = image
            }
        } else {
            let tintedConfig = baseConfig.applying(
                NSImage.SymbolConfiguration(paletteColors: [.controlAccentColor])
            )
            if let image = NSImage(
                systemSymbolName: SearchWindowMetrics.symbolName(for: choice),
                accessibilityDescription: title
            )?.withSymbolConfiguration(tintedConfig) {
                image.isTemplate = false
                item.image = image
            }
        }
    }

    public func menu(_ menu: NSMenu, willHighlight item: NSMenuItem?) {
        guard let selectedIndex = selectedItemIndex,
              let selectedItem = selectedMenuItem,
              SearchWindowMetrics.filterTypeChoices.indices.contains(selectedIndex)
        else {
            return
        }
        let choice = SearchWindowMetrics.filterTypeChoices[selectedIndex]
        let title = choice.map { SearchWindowMetrics.defaultTypeTitle(for: $0) } ?? "All"
        applySelectedAppearance(
            to: selectedItem,
            choice: choice,
            title: title,
            isHighlighted: item === selectedItem
        )
    }

    /// Computes the `NSMenu.popUp(positioning:at:in:)` origin in `view`'s coordinate space so the
    /// menu's top edge opens just below `searchFieldFrame` and its right edge aligns with
    /// `searchFieldFrame.maxX`. When `positionedItemIndex` is non-nil (for `positioning: item`),
    /// the vertical origin is shifted down by that item's vertical offset within the menu so the
    /// menu's top edge stays anchored below the search field instead of shifting upward.
    public static func popUpLocation(
        searchFieldFrame: CGRect,
        menuSize: NSSize,
        in view: NSView,
        positionedItemIndex: Int? = nil,
        itemCount: Int = SearchWindowMetrics.filterTypeChoices.count,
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
        var yFromTop = effectiveFrame.maxY + verticalGap
        if let index = positionedItemIndex, itemCount > 0 {
            let clampedIndex = min(max(index, 0), itemCount - 1)
            // Native NSMenu has ~5pt top/bottom chrome padding around uniform menu rows.
            let verticalChrome: CGFloat = 10
            let rowHeight = max(1, (menuSize.height - verticalChrome) / CGFloat(itemCount))
            yFromTop += CGFloat(clampedIndex) * rowHeight
        }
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
        let selectedIndex = SearchWindowMetrics.filterTypeChoices.firstIndex(of: selectedKind) ?? 0
        let positioningItem = menu.items.indices.contains(selectedIndex) ? menu.items[selectedIndex] : nil
        let location = Self.popUpLocation(
            searchFieldFrame: searchFieldFrame,
            menuSize: menu.size,
            in: view,
            positionedItemIndex: positioningItem != nil ? selectedIndex : nil,
            itemCount: menu.items.count
        )
        menu.popUp(positioning: positioningItem, at: location, in: view)
    }

    @objc private func handleMenuItem(_ sender: NSMenuItem) {
        let choices = SearchWindowMetrics.filterTypeChoices
        guard choices.indices.contains(sender.tag) else { return }
        onSelect?(choices[sender.tag])
    }
}
