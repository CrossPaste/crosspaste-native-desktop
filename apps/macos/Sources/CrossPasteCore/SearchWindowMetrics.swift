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

    /// Exact Kotlin `lightSideBarColors` / `darkSideBarColors` ARGB values from `PasteTypeColors.kt`.
    public static func headerBackgroundArgb(for kind: PasteKind, isDark: Bool) -> Int32 {
        let bits: UInt32
        if isDark {
            switch kind {
            case .color: bits = 0xFFF9_656B
            case .file: bits = 0xFFE3_B220
            case .html: bits = 0xFF71_58C4
            case .image: bits = 0xFF00_5F53
            case .rtf: bits = 0xFFE3_6A6A
            case .text: bits = 0xFF2C_5F9A
            case .url: bits = 0xFF23_6952
            case .unknown: bits = 0xFF4A_5568
            }
        } else {
            switch kind {
            case .color: bits = 0xFFFF_E1E3
            case .file: bits = 0xFFFB_EF92
            case .html: bits = 0xFFEF_D6FF
            case .image: bits = 0xFF9F_DB91
            case .rtf: bits = 0xFFFF_D6C9
            case .text: bits = 0xFFB6_DCF4
            case .url: bits = 0xFFB2_DAA8
            case .unknown: bits = 0xFFE2_E8F0
            }
        }
        return Int32(bitPattern: bits)
    }

    public static func headerBackgroundColor(for kind: PasteKind, isDark: Bool) -> Color {
        ColorFormatting.swiftUIColor(fromArgb: headerBackgroundArgb(for: kind, isDark: isDark))
    }

    /// Exact Kotlin `PasteTypeExt` `IconData` foreground/background ARGB colors for
    /// `SideDefaultPasteTypeIcon.kt`.
    public static func defaultTypeIconColors(
        for kind: PasteKind,
        isDark: Bool
    ) -> (foregroundArgb: Int32, backgroundArgb: Int32) {
        let fg: UInt32
        let bg: UInt32
        if isDark {
            switch kind {
            case .text, .unknown:
                fg = 0xFF60_A5FA; bg = 0xFF1E_3A5F
            case .image:
                fg = 0xFFF8_7171; bg = 0xFF5C_1A1A
            case .file:
                fg = 0xFFA7_8BFA; bg = 0xFF3B_1F6E
            case .url:
                fg = 0xFF4A_DE80; bg = 0xFF14_412A
            case .color:
                fg = 0xFFFB_BF24; bg = 0xFF4A_3310
            case .html:
                fg = 0xFFFB_923C; bg = 0xFF4A_2A0A
            case .rtf:
                fg = 0xFF22_D3EE; bg = 0xFF16_4E63
            }
        } else {
            switch kind {
            case .text, .unknown:
                fg = 0xFF1B_6EF3; bg = 0xFFE8_F0FE
            case .image:
                fg = 0xFFEF_4444; bg = 0xFFFE_E2E2
            case .file:
                fg = 0xFF7C_3AED; bg = 0xFFF3_E8FF
            case .url:
                fg = 0xFF1E_A446; bg = 0xFFE6_F4EA
            case .color:
                fg = 0xFFD9_7706; bg = 0xFFFE_F3C7
            case .html:
                fg = 0xFFE8_710A; bg = 0xFFFE_F0E1
            case .rtf:
                fg = 0xFF08_91B2; bg = 0xFFE0_F7FA
            }
        }
        return (Int32(bitPattern: fg), Int32(bitPattern: bg))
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

    /// Ordered paste type choices matching Kotlin `PasteSelectionViewModel.pasteTypeChoices`.
    public static let filterTypeChoices: [PasteKind?] = [
        nil, .text, .html, .rtf, .url, .image, .file, .color,
    ]

    /// Unified pill height for tag chips, inline editable tag chips, and the trailing `+` button.
    public static let tagChipHeight: CGFloat = 28

    /// Minimum width for the pill-shaped `+` add-tag button so it stays wider than tall (`Capsule`).
    public static let tagAddChipMinWidth: CGFloat = 40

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
