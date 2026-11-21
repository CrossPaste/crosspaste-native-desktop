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

    public let windowHeight: CGFloat
    public let cardSize: CGFloat
    public let cardTitleHeight: CGFloat
    public let cardContentHeight: CGFloat

    public init(searchWindowHeight: CGFloat = SearchWindowMetrics.defaultHeight) {
        let clamped = min(max(searchWindowHeight, Self.minHeight), Self.maxHeight)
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

    /// Preset ARGB tag colors for new tags.
    public static let defaultTagColors: [Int64] = [
        0xFF3B_82F6,
        0xFFEF_4444,
        0xFF10_B981,
        0xFFF5_9E0B,
        0xFF8B_5CF6,
        0xFFEC_4899,
        0xFF06_B6D4,
    ]
}
