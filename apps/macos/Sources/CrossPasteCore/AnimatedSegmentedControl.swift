import SwiftUI

/// Design metrics mirroring Kotlin `AnimatedSegmentedControl.kt` 1:1.
public enum AnimatedSegmentedControlMetrics {
    public static let trackCornerRadius: CGFloat = CrossPasteUISize.small2X       // 12 pt
    public static let trackPadding: CGFloat = CrossPasteUISize.tiny3X             // 4 pt
    public static let indicatorCornerRadius: CGFloat = CrossPasteUISize.tiny      // 8 pt
    public static let itemHorizontalPadding: CGFloat = CrossPasteUISize.medium    // 16 pt
    public static let itemVerticalPadding: CGFloat = CrossPasteUISize.tiny        // 8 pt
    public static let labelFontSize: CGFloat = 12                                 // Material labelMedium
    public static let springResponse: Double = 0.32
    public static let springDampingFraction: Double = 0.8
}

/// Reusable animated segmented switcher mirroring Kotlin `AnimatedSegmentedControl.kt`:
/// - Rounded track (`surfaceContainerHighest`, `12 pt` corner radius, `4 pt` inset)
/// - Spring-animated sliding indicator thumb (`surface`, `8 pt` corner radius)
/// - Bold primary active label, muted inactive label with subtle hover highlight
/// - Automatically sizes to its options and supports RTL & Reduce Motion
public struct CrossPasteAnimatedSegmentedControl<Item: Hashable>: View {
    public let items: [Item]
    public let selectedItem: Item
    public let label: (Item) -> String
    public let itemHorizontalPadding: CGFloat
    public let itemVerticalPadding: CGFloat
    public let onSelect: (Item) -> Void

    @Environment(\.crossPasteTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Namespace private var indicatorNamespace

    public init(
        items: [Item],
        selectedItem: Item,
        itemHorizontalPadding: CGFloat = AnimatedSegmentedControlMetrics.itemHorizontalPadding,
        itemVerticalPadding: CGFloat = AnimatedSegmentedControlMetrics.itemVerticalPadding,
        label: @escaping (Item) -> String,
        onSelect: @escaping (Item) -> Void
    ) {
        self.items = items
        self.selectedItem = selectedItem
        self.itemHorizontalPadding = itemHorizontalPadding
        self.itemVerticalPadding = itemVerticalPadding
        self.label = label
        self.onSelect = onSelect
    }

    private var slidingAnimation: Animation {
        if reduceMotion {
            return .easeInOut(duration: 0.15)
        }
        return .spring(
            response: AnimatedSegmentedControlMetrics.springResponse,
            dampingFraction: AnimatedSegmentedControlMetrics.springDampingFraction
        )
    }

    public var body: some View {
        HStack(spacing: 0) {
            ForEach(items, id: \.self) { item in
                let isSelected = item == selectedItem
                SegmentedItemButton(
                    title: label(item),
                    isSelected: isSelected,
                    horizontalPadding: itemHorizontalPadding,
                    verticalPadding: itemVerticalPadding,
                    indicatorNamespace: indicatorNamespace
                ) {
                    guard !isSelected else { return }
                    withAnimation(slidingAnimation) {
                        onSelect(item)
                    }
                }
            }
        }
        .padding(AnimatedSegmentedControlMetrics.trackPadding)
        .background(
            RoundedRectangle(
                cornerRadius: AnimatedSegmentedControlMetrics.trackCornerRadius,
                style: .continuous
            )
            .fill(theme.surfaceContainerHighest)
        )
        .animation(slidingAnimation, value: selectedItem)
    }
}

private struct SegmentedItemButton: View {
    let title: String
    let isSelected: Bool
    let horizontalPadding: CGFloat
    let verticalPadding: CGFloat
    let indicatorNamespace: Namespace.ID
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    private var itemShape: RoundedRectangle {
        RoundedRectangle(
            cornerRadius: AnimatedSegmentedControlMetrics.indicatorCornerRadius,
            style: .continuous
        )
    }

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(
                    theme.font(
                        size: AnimatedSegmentedControlMetrics.labelFontSize,
                        weight: isSelected ? .bold : .regular
                    )
                )
                .foregroundStyle(isSelected ? theme.primary : theme.onSurfaceVariant)
                .lineLimit(1)
                .padding(.horizontal, horizontalPadding)
                .padding(.vertical, verticalPadding)
                .background {
                    ZStack {
                        if isSelected {
                            itemShape
                                .fill(theme.surface)
                                .shadow(
                                    color: Color.black.opacity(theme.isDark ? 0.22 : 0.06),
                                    radius: 2,
                                    x: 0,
                                    y: 1
                                )
                                .matchedGeometryEffect(
                                    id: "CrossPasteAnimatedSegmentedIndicator",
                                    in: indicatorNamespace
                                )
                        } else if isHovered {
                            itemShape
                                .fill(theme.onSurface.opacity(0.08))
                        }
                    }
                }
                .contentShape(itemShape)
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.15)) {
                isHovered = hovering
            }
        }
        .animation(.easeInOut(duration: 0.2), value: isSelected)
        .accessibilityLabel(title)
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : [.isButton])
    }
}
