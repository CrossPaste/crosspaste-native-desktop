import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Exact 1:1 geometry and theme color constants ported from Kotlin `DesktopAppSize.kt` and
/// `PasteTypeColors.kt`. On macOS, Compose `1 dp == 1 pt`.
public struct SearchWindowMetrics: Equatable, Sendable {
    public static let minHeight: CGFloat = 250
    public static let maxHeight: CGFloat = 420
    public static let defaultHeight: CGFloat = 332

    public static let topBarHeight: CGFloat = 64
    public static let padding: CGFloat = 16
    public static let sideTitleHeightRatio: CGFloat = 60.0 / 252.0
    public static let cardCornerRadius: CGFloat = 10
    public static let selectionBorderWidth: CGFloat = 3
    public static let bottomBarHeight: CGFloat = 60
    /// Kotlin `SideDefaultPasteTypeIcon.kt`: `RoundedCornerShape(topStart = tiny2X, bottomStart = tiny2X)` (`tiny2X = 6.dp`).
    public static let defaultSideIconCornerRadius: CGFloat = 6
    /// Kotlin `SideDefaultPasteTypeIcon.kt`: `padding(start = tiny, end = tiny)` (`tiny = 8.dp`).
    public static let defaultSideIconHorizontalPadding: CGFloat = 8
    /// Kotlin `SideDefaultPasteTypeIcon.kt`: `size(xxxxLarge)` (`xxxxLarge = 48.dp`).
    public static let defaultSideIconSize: CGFloat = 48
    /// Maximum fraction of `cardSize` a top-right source icon may occupy so wide/panoramic icons
    /// still leave room for the card title and relative time.
    public static let maxSideIconWidthRatio: CGFloat = 0.45

    public let windowHeight: CGFloat
    public let cardSize: CGFloat
    public let cardTitleHeight: CGFloat
    public let cardContentHeight: CGFloat

    public static func clampHeight(_ height: CGFloat) -> CGFloat {
        min(max(height, Self.minHeight), Self.maxHeight)
    }

    public init(searchWindowHeight: CGFloat = SearchWindowMetrics.defaultHeight) {
        let clamped = Self.clampHeight(searchWindowHeight)
        self.windowHeight = clamped
        self.cardSize = clamped - Self.topBarHeight - Self.padding
        self.cardTitleHeight = self.cardSize * Self.sideTitleHeightRatio
        self.cardContentHeight = self.cardSize - self.cardTitleHeight
    }

    /// Computes the bottom-docked, full-width frame on the active screen in AppKit coordinates
    /// (bottom-left origin, Y pointing up), matching Kotlin `DesktopAppSize.getSearchWindowState`.
    public static func bottomDockedFrame(screenFrame: NSRect, searchWindowHeight: CGFloat) -> NSRect {
        let metrics = SearchWindowMetrics(searchWindowHeight: searchWindowHeight)
        return NSRect(
            x: screenFrame.minX,
            y: screenFrame.minY,
            width: screenFrame.width,
            height: metrics.windowHeight
        )
    }

    /// Exact Kotlin `lightSideBarColors` / `darkSideBarColors` ARGB values sourced from the
    /// shared Rust `ThemePalette` (`crosspaste-ui-core::theme`), preserving the neutral fallback
    /// for `.unknown` cards.
    public static func headerBackgroundArgb(for kind: PasteKind, isDark: Bool) -> Int32 {
        let sideBar = CrossPasteTheme.resolve(isDark: isDark).palette.pasteTypeSideBar
        let bits: UInt32
        switch kind {
        case .color: bits = sideBar.color
        case .file: bits = sideBar.file
        case .html: bits = sideBar.html
        case .image: bits = sideBar.image
        case .rtf: bits = sideBar.rtf
        case .text: bits = sideBar.text
        case .url: bits = sideBar.url
        case .unknown: bits = isDark ? 0xFF4A_5568 : 0xFFE2_E8F0
        }
        return Int32(bitPattern: bits)
    }

    public static func headerBackgroundColor(for kind: PasteKind, isDark: Bool) -> Color {
        ColorFormatting.swiftUIColor(fromArgb: headerBackgroundArgb(for: kind, isDark: isDark))
    }

    /// Exact Kotlin `PasteTypeExt` `IconData` foreground/background ARGB colors sourced from the
    /// shared Rust `ThemePalette` for `SideDefaultPasteTypeIcon.kt`.
    public static func defaultTypeIconColors(
        for kind: PasteKind,
        isDark: Bool
    ) -> (foregroundArgb: Int32, backgroundArgb: Int32) {
        let icons = CrossPasteTheme.resolve(isDark: isDark).palette.pasteTypeIcons
        let pair: IconColorPair
        switch kind {
        case .text, .unknown: pair = icons.text
        case .image: pair = icons.image
        case .file: pair = icons.file
        case .url: pair = icons.url
        case .color: pair = icons.color
        case .html: pair = icons.html
        case .rtf: pair = icons.rtf
        }
        return (Int32(bitPattern: pair.color), Int32(bitPattern: pair.bgColor))
    }

    /// Returns black or white for best readability against an ARGB background, matching Kotlin
    /// `ColorAccessibility.getBestTextColor()`.
    public static func bestTextColor(forBackgroundArgb argb: Int32) -> Color {
        let c = ColorFormatting.components(fromArgb: argb)
        func linearize(_ channel: Double) -> Double {
            channel <= 0.03928 ? channel / 12.92 : pow((channel + 0.055) / 1.055, 2.4)
        }
        let luminance = 0.2126 * linearize(c.red) + 0.7152 * linearize(c.green) + 0.0722 * linearize(c.blue)
        return luminance > 0.45 ? Color.black.opacity(0.88) : Color.white
    }

    public static func defaultTypeTitle(for kind: PasteKind) -> String {
        switch kind {
        case .text: return "Text"
        case .html: return "HTML"
        case .url: return "URL"
        case .rtf: return "RTF"
        case .image: return "Image"
        case .file: return "Files"
        case .color: return "Color"
        case .unknown: return "Item"
        }
    }

    public static func symbolName(for kind: PasteKind?) -> String {
        guard let kind else { return "square.grid.2x2" }
        switch kind {
        case .text: return "doc.text"
        case .html: return "chevron.left.forwardslash.chevron.right"
        case .url: return "link"
        case .rtf: return "doc.richtext"
        case .image: return "photo"
        case .file: return "folder"
        case .color: return "paintpalette"
        case .unknown: return "doc"
        }
    }

    /// Exact Kotlin `PasteTypeExt.kt` / `SearchTrailingIcon.kt` Material Symbols icon mapping.
    public static func icon(for kind: PasteKind?) -> CrossPasteIcon {
        guard let kind else { return .category }
        switch kind {
        case .text, .unknown: return .title
        case .image: return .image
        case .file: return .docs
        case .url: return .link
        case .color: return .palette
        case .html: return .code
        case .rtf: return .article
        }
    }

    /// Ordered paste type choices matching Kotlin `PasteSelectionViewModel.pasteTypeChoices`.
    public static let filterTypeChoices: [PasteKind?] = [
        nil, .text, .html, .rtf, .url, .image, .file, .color,
    ]

    /// Unified pill height for tag chips, inline editable tag chips, and the trailing `+` button,
    /// matching Kotlin `AppUISize.xxLarge` (`32 dp`).
    public static let tagChipHeight: CGFloat = 32

    /// Minimum width for the pill-shaped `+` add-tag button so it stays wider than tall (`Capsule`),
    /// matching Kotlin `AssistChip` (`height = 32 dp`, horizontal label padding + `16 dp` icon).
    public static let tagAddChipMinWidth: CGFloat = 44

    /// Default name prefilled for an inline new tag chip, matching Kotlin `copywriter.getText("unnamed")`.
    public static let defaultNewTagName: String = "Unnamed"

    /// Exact Kotlin `PasteTag.colors` ARGB swatch palette.
    public static let defaultTagColors: [Int64] = [
        0xFFFF_3B30,
        0xFFFF_9500,
        0xFFFF_CC00,
        0xFF4C_D964,
        0xFF00_7AFF,
        0xFFAF_52DE,
        0xFFFF_2D55,
        0xFF8E_8E93,
    ]

    /// Computes the next default tag color from `maxSortOrder`, matching Kotlin `PasteTag.createDefaultPasteTag`.
    public static func defaultTagColor(forNextSortOrder maxSortOrder: Int64) -> Int64 {
        let nextOrder = maxSortOrder + 1
        let count = Int64(defaultTagColors.count)
        let index = Int(((nextOrder % count) + count) % count)
        return defaultTagColors[index]
    }
}

/// Visual interaction edge state for a tag chip, matching Kotlin `TagChipEdge` (`EditableTagChip.kt`).
public enum TagChipEdge: Equatable, Sendable {
    case rest
    case hovered
    case selected

    public var borderWidth: CGFloat {
        switch self {
        case .rest: return 1.0
        case .hovered: return 1.5
        case .selected: return 2.0
        }
    }

    public var lipDepth: CGFloat {
        switch self {
        case .rest: return 0
        case .hovered, .selected: return 1.0
        }
    }
}

/// 1:1 port of Kotlin `TagChipPalette` / `rememberTagChipPalette` (`EditableTagChip.kt`).
///
/// Tag chip fills are flattened onto the opaque app surface rather than left translucent so they
/// remain crisp, legible pastel pills over the acrylic/Liquid Glass search window backdrop.
public struct TagChipPalette: Equatable, Sendable {
    public let accentArgb: UInt32
    public let contentArgb: UInt32
    public let containerArgb: UInt32
    public let selectedContainerArgb: UInt32
    public let restBorderArgb: UInt32
    public let closeIconArgb: UInt32

    public var accent: Color { Color(argb: accentArgb) }
    public var content: Color { Color(argb: contentArgb) }
    public var container: Color { Color(argb: containerArgb) }
    public var selectedContainer: Color { Color(argb: selectedContainerArgb) }
    public var restBorder: Color { Color(argb: restBorderArgb) }
    public var closeIcon: Color { Color(argb: closeIconArgb) }

    public func borderColor(for edge: TagChipEdge) -> Color {
        edge == .rest ? restBorder : accent
    }

    public static func resolve(
        tagColor: Int64,
        theme: CrossPasteTheme
    ) -> TagChipPalette {
        resolve(
            tagColor: tagColor,
            isDark: theme.isDark,
            surfaceArgb: theme.palette.scheme.surface
        )
    }

    public static func resolve(
        tagColor: Int64,
        isDark: Bool,
        surfaceArgb: UInt32
    ) -> TagChipPalette {
        let accentBits = UInt32(bitPattern: Int32(truncatingIfNeeded: tagColor))
        let contentBits = isDark
            ? lerpArgb(accentBits, 0xFFFF_FFFF, fraction: 0.35)
            : lerpArgb(accentBits, 0xFF00_0000, fraction: 0.50)
        let containerBits = compositeOver(
            foregroundArgb: withAlpha(accentBits, alpha: isDark ? 0.22 : 0.16),
            backgroundArgb: surfaceArgb
        )
        let selectedContainerBits = compositeOver(
            foregroundArgb: withAlpha(accentBits, alpha: isDark ? 0.36 : 0.28),
            backgroundArgb: surfaceArgb
        )
        let restBorderBits = withAlpha(accentBits, alpha: isDark ? 0.45 : 0.40)
        let closeIconBits = withAlpha(contentBits, alpha: 0.75)

        return TagChipPalette(
            accentArgb: accentBits,
            contentArgb: contentBits,
            containerArgb: containerBits,
            selectedContainerArgb: selectedContainerBits,
            restBorderArgb: restBorderBits,
            closeIconArgb: closeIconBits
        )
    }

    public static func withAlpha(_ argb: UInt32, alpha: Double) -> UInt32 {
        let clamped = min(max(alpha, 0), 1)
        let a = UInt32((clamped * 255.0).rounded())
        return (a << 24) | (argb & 0x00FF_FFFF)
    }

    public static func lerpArgb(_ start: UInt32, _ stop: UInt32, fraction: Double) -> UInt32 {
        let t = min(max(fraction, 0), 1)
        let sa = Double((start >> 24) & 0xFF)
        let sr = Double((start >> 16) & 0xFF)
        let sg = Double((start >> 8) & 0xFF)
        let sb = Double(start & 0xFF)

        let ea = Double((stop >> 24) & 0xFF)
        let er = Double((stop >> 16) & 0xFF)
        let eg = Double((stop >> 8) & 0xFF)
        let eb = Double(stop & 0xFF)

        let a = UInt32((sa + (ea - sa) * t).rounded())
        let r = UInt32((sr + (er - sr) * t).rounded())
        let g = UInt32((sg + (eg - sg) * t).rounded())
        let b = UInt32((sb + (eb - sb) * t).rounded())
        return (a << 24) | (r << 16) | (g << 8) | b
    }

    public static func compositeOver(foregroundArgb: UInt32, backgroundArgb: UInt32) -> UInt32 {
        let fa = Double((foregroundArgb >> 24) & 0xFF) / 255.0
        let fr = Double((foregroundArgb >> 16) & 0xFF) / 255.0
        let fg = Double((foregroundArgb >> 8) & 0xFF) / 255.0
        let fb = Double(foregroundArgb & 0xFF) / 255.0

        let ba = Double((backgroundArgb >> 24) & 0xFF) / 255.0
        let br = Double((backgroundArgb >> 16) & 0xFF) / 255.0
        let bg = Double((backgroundArgb >> 8) & 0xFF) / 255.0
        let bb = Double(backgroundArgb & 0xFF) / 255.0

        let outA = fa + ba * (1.0 - fa)
        guard outA > 0 else { return 0 }
        let outR = (fr * fa + br * ba * (1.0 - fa)) / outA
        let outG = (fg * fa + bg * ba * (1.0 - fa)) / outA
        let outB = (fb * fa + bb * ba * (1.0 - fa)) / outA

        let a = UInt32((min(max(outA, 0), 1) * 255.0).rounded())
        let r = UInt32((min(max(outR, 0), 1) * 255.0).rounded())
        let g = UInt32((min(max(outG, 0), 1) * 255.0).rounded())
        let b = UInt32((min(max(outB, 0), 1) * 255.0).rounded())
        return (a << 24) | (r << 16) | (g << 8) | b
    }
}
