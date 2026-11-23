import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class CrossPasteThemeTests: XCTestCase {
    func testLightAndDarkPalettesMatchKotlinTokens() {
        let light = CrossPasteTheme.light
        XCTAssertFalse(light.isDark)
        XCTAssertEqual(light.palette.ui.contentBackground, 0xFFF6_F7F8)
        XCTAssertEqual(light.palette.ui.sectionCardBackground, 0xFFFF_FFFF)
        XCTAssertEqual(light.palette.ui.sidebarBackground, 0xFFFF_FFFF)
        XCTAssertEqual(light.palette.ui.sectionCardBorder, 0xFFE5_E7EB)
        XCTAssertEqual(light.palette.scheme.onSurface, 0xFF1A_1A1A)
        XCTAssertEqual(light.palette.iconColors.indigo.bgColor, 0xFFE0_E7FF)
        XCTAssertEqual(light.palette.iconColors.indigo.color, 0xFF63_66F1)

        let dark = CrossPasteTheme.dark
        XCTAssertTrue(dark.isDark)
        XCTAssertEqual(dark.palette.ui.contentBackground, 0xFF0A_0A0A)
        XCTAssertEqual(dark.palette.ui.sidebarBackground, 0xFF17_1717)
        XCTAssertEqual(dark.palette.ui.sectionCardBackground, 0xFF1F_1F1F)
        XCTAssertEqual(dark.palette.ui.sectionCardBorder, 0xFF37_4151)
        XCTAssertEqual(dark.palette.scheme.onSurface, 0xFFFA_FAFA)
    }

    func testResolveThemeRespectsModeAndSystemAppearance() {
        XCTAssertFalse(CrossPasteTheme.resolve(themeMode: .light, systemColorScheme: .dark).isDark)
        XCTAssertTrue(CrossPasteTheme.resolve(themeMode: .dark, systemColorScheme: .light).isDark)
        XCTAssertFalse(CrossPasteTheme.resolve(themeMode: .system, systemColorScheme: .light).isDark)
        XCTAssertTrue(CrossPasteTheme.resolve(themeMode: .system, systemColorScheme: .dark).isDark)
    }

    func testSettingsDimensionsMatchKotlinAppUISize() {
        XCTAssertEqual(CrossPasteUISize.sectionCardCornerRadius, 16)
        XCTAssertEqual(CrossPasteUISize.settingDividerLeadingInset, 48)
        XCTAssertEqual(CrossPasteUISize.settingRowMinHeight, 60)
        XCTAssertEqual(CrossPasteUISize.smallSettingRowMinHeight, 48)
        XCTAssertEqual(CrossPasteUISize.iconBadgeSize(isSmall: false), 36)
        XCTAssertEqual(CrossPasteUISize.iconGlyphSize(isSmall: false), 18)
        XCTAssertEqual(CrossPasteUISize.iconBadgeCornerRadius(isSmall: false), 10)
        XCTAssertEqual(CrossPasteUISize.iconBadgeSize(isSmall: true), 32)
        XCTAssertEqual(CrossPasteUISize.iconGlyphSize(isSmall: true), 16)
        XCTAssertEqual(CrossPasteUISize.iconBadgeCornerRadius(isSmall: true), 8)
    }
}
