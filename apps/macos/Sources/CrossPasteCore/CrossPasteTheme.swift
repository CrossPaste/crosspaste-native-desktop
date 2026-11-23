import AppKit
import CrossPasteFFI
import SwiftUI

public extension Color {
    /// Creates a SwiftUI `Color` from a packed 32-bit sRGB ARGB value (`0xAARRGGBB`)
    /// returned by `crosspaste-ui-core` / `CrossPasteFFI`.
    init(argb: UInt32) {
        let a = Double((argb >> 24) & 0xFF) / 255.0
        let r = Double((argb >> 16) & 0xFF) / 255.0
        let g = Double((argb >> 8) & 0xFF) / 255.0
        let b = Double(argb & 0xFF) / 255.0
        self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
    }
}

public extension NSColor {
    /// Creates an `NSColor` in sRGB from a packed 32-bit ARGB value (`0xAARRGGBB`).
    convenience init(argb: UInt32) {
        let a = CGFloat((argb >> 24) & 0xFF) / 255.0
        let r = CGFloat((argb >> 16) & 0xFF) / 255.0
        let g = CGFloat((argb >> 8) & 0xFF) / 255.0
        let b = CGFloat(argb & 0xFF) / 255.0
        self.init(srgbRed: r, green: g, blue: b, alpha: a)
    }
}

/// Design-system spacing and corner-radius tokens matching Kotlin `AppUISize.kt`.
public enum CrossPasteUISize {
    public static let tiny5X: CGFloat = 1
    public static let tiny4X: CGFloat = 2
    public static let tiny3X: CGFloat = 4
    public static let tiny2X: CGFloat = 6
    public static let tiny: CGFloat = 8
    public static let small3X: CGFloat = 10
    public static let small2X: CGFloat = 12
    public static let small: CGFloat = 14
    public static let medium: CGFloat = 16
    public static let large: CGFloat = 18
    public static let large2X: CGFloat = 20
    public static let xLarge: CGFloat = 24
    public static let xxLarge: CGFloat = 32
    public static let xxxLarge: CGFloat = 36
    public static let xxxxLarge: CGFloat = 48
    public static let huge: CGFloat = 60

    /// Card corner radius (`MaterialTheme.shapes.large` = `16 dp`).
    public static let sectionCardCornerRadius: CGFloat = 16
    /// Divider leading inset matching Kotlin `Modifier.padding(start = xxxxLarge)`.
    public static let settingDividerLeadingInset: CGFloat = xxxxLarge

    /// Normal setting row minimum height (`LocalSmallSettingItemState == false`).
    public static let settingRowMinHeight: CGFloat = huge
    /// Compact setting row minimum height (`LocalSmallSettingItemState == true`).
    public static let smallSettingRowMinHeight: CGFloat = xxxxLarge

    /// Icon badge dimensions matching Kotlin `IconData.IconContent(isSmallIcon:)`.
    public static func iconBadgeSize(isSmall: Bool) -> CGFloat {
        isSmall ? xxLarge : xxxLarge
    }

    public static func iconGlyphSize(isSmall: Bool) -> CGFloat {
        isSmall ? medium : large
    }

    public static func iconBadgeCornerRadius(isSmall: Bool) -> CGFloat {
        isSmall ? tiny : small3X
    }
}

/// SwiftUI-friendly wrapper around the shared Rust `ThemePalette` (`crosspaste-ui-core`).
public struct CrossPasteTheme: Equatable, Sendable {
    public let palette: ThemePalette
    public let fontFamily: String?

    public init(palette: ThemePalette, fontFamily: String? = nil) {
        self.palette = palette
        self.fontFamily = fontFamily
    }

    public static let light = CrossPasteTheme(palette: CrossPasteFFI.themePalette(isDark: false))
    public static let dark = CrossPasteTheme(palette: CrossPasteFFI.themePalette(isDark: true))

    public static func resolve(isDark: Bool, fontFamily: String? = nil) -> CrossPasteTheme {
        let base = isDark ? Self.dark : Self.light
        guard let fontFamily, !fontFamily.isEmpty else {
            return base
        }
        return CrossPasteTheme(palette: base.palette, fontFamily: fontFamily)
    }

    public static func resolve(
        themeMode: ThemeMode,
        systemColorScheme: ColorScheme,
        fontURI: String = ""
    ) -> CrossPasteTheme {
        let isDark = CrossPasteFFI.resolveIsDark(
            themeMode: themeMode,
            isSystemDark: systemColorScheme == .dark
        )
        let family = CrossPasteFontResolver.familyName(fromURI: fontURI)
        return resolve(isDark: isDark, fontFamily: family)
    }

    public func font(size: CGFloat, weight: Font.Weight = .regular) -> Font {
        CrossPasteFontResolver.swiftUIFont(familyName: fontFamily, size: size, weight: weight)
    }

    public var isDark: Bool { palette.isDark }

    // MARK: - Material 3 Color Scheme (`CrossPasteColor.kt`)

    public var primary: Color { Color(argb: palette.scheme.primary) }
    public var onPrimary: Color { Color(argb: palette.scheme.onPrimary) }
    public var primaryContainer: Color { Color(argb: palette.scheme.primaryContainer) }
    public var onPrimaryContainer: Color { Color(argb: palette.scheme.onPrimaryContainer) }

    public var secondary: Color { Color(argb: palette.scheme.secondary) }
    public var onSecondary: Color { Color(argb: palette.scheme.onSecondary) }
    public var secondaryContainer: Color { Color(argb: palette.scheme.secondaryContainer) }
    public var onSecondaryContainer: Color { Color(argb: palette.scheme.onSecondaryContainer) }

    public var tertiary: Color { Color(argb: palette.scheme.tertiary) }
    public var onTertiary: Color { Color(argb: palette.scheme.onTertiary) }
    public var tertiaryContainer: Color { Color(argb: palette.scheme.tertiaryContainer) }
    public var onTertiaryContainer: Color { Color(argb: palette.scheme.onTertiaryContainer) }

    public var error: Color { Color(argb: palette.scheme.error) }
    public var onError: Color { Color(argb: palette.scheme.onError) }
    public var errorContainer: Color { Color(argb: palette.scheme.errorContainer) }
    public var onErrorContainer: Color { Color(argb: palette.scheme.onErrorContainer) }

    public var background: Color { Color(argb: palette.scheme.background) }
    public var onBackground: Color { Color(argb: palette.scheme.onBackground) }
    public var surface: Color { Color(argb: palette.scheme.surface) }
    public var onSurface: Color { Color(argb: palette.scheme.onSurface) }
    public var surfaceVariant: Color { Color(argb: palette.scheme.surfaceVariant) }
    public var onSurfaceVariant: Color { Color(argb: palette.scheme.onSurfaceVariant) }
    public var outline: Color { Color(argb: palette.scheme.outline) }
    public var outlineVariant: Color { Color(argb: palette.scheme.outlineVariant) }

    public var surfaceBright: Color { Color(argb: palette.scheme.surfaceBright) }
    public var surfaceContainerLowest: Color { Color(argb: palette.scheme.surfaceContainerLowest) }
    public var surfaceContainerLow: Color { Color(argb: palette.scheme.surfaceContainerLow) }
    public var surfaceContainer: Color { Color(argb: palette.scheme.surfaceContainer) }
    public var surfaceContainerHigh: Color { Color(argb: palette.scheme.surfaceContainerHigh) }
    public var surfaceContainerHighest: Color { Color(argb: palette.scheme.surfaceContainerHighest) }

    // MARK: - AppUIColors (`AppUIColors.kt`)

    public var appBackground: Color { Color(argb: palette.ui.appBackground) }
    public var contentBackground: Color { Color(argb: palette.ui.contentBackground) }
    public var sectionCardBackground: Color { Color(argb: palette.ui.sectionCardBackground) }
    public var sidebarBackground: Color { Color(argb: palette.ui.sidebarBackground) }
    public var sectionCardBorder: Color { Color(argb: palette.ui.sectionCardBorder) }
    public var sectionTitleColor: Color { Color(argb: palette.ui.sectionTitleColor) }
    public var generalBackground: Color { Color(argb: palette.ui.generalBackground) }
    public var lightBorderColor: Color { Color(argb: palette.ui.lightBorderColor) }
    public var selectedMenuBackground: Color { Color(argb: palette.ui.selectedMenuBackground) }

    // MARK: - Semantic & Icon Palettes (`ThemeExt.kt`)

    public var mutedText: Color { Color(argb: palette.mutedText) }
    public var successColor: Color { Color(argb: palette.success.color) }
    public var successContainer: Color { Color(argb: palette.success.container) }
    public var successOnContainer: Color { Color(argb: palette.success.onContainer) }
    public var successSurface: Color { Color(argb: palette.success.surface) }
    public var infoColor: Color { Color(argb: palette.info.color) }
    public var infoContainer: Color { Color(argb: palette.info.container) }
    public var infoOnContainer: Color { Color(argb: palette.info.onContainer) }
    public var infoSurface: Color { Color(argb: palette.info.surface) }
    public var neutralColor: Color { Color(argb: palette.neutral.color) }
    public var neutralContainer: Color { Color(argb: palette.neutral.container) }
    public var neutralOnContainer: Color { Color(argb: palette.neutral.onContainer) }
    public var neutralSurface: Color { Color(argb: palette.neutral.surface) }
    public var warningColor: Color { Color(argb: palette.warning.color) }
    public var warningContainer: Color { Color(argb: palette.warning.container) }
    public var warningOnContainer: Color { Color(argb: palette.warning.onContainer) }
    public var iconColors: IconColorSet { palette.iconColors }

    public var brandGradient: LinearGradient {
        LinearGradient(
            stops: [
                .init(color: Color(argb: palette.brandGradient.top), location: 0.0),
                .init(color: Color(argb: palette.brandGradient.middle), location: 0.5),
                .init(color: Color(argb: palette.brandGradient.bottom), location: 1.0),
            ],
            startPoint: .top,
            endPoint: .bottom
        )
    }
}

private struct CrossPasteThemeKey: EnvironmentKey {
    static let defaultValue: CrossPasteTheme = .light
}

public extension EnvironmentValues {
    var crossPasteTheme: CrossPasteTheme {
        get { self[CrossPasteThemeKey.self] }
        set { self[CrossPasteThemeKey.self] = newValue }
    }
}
