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

    func testSearchWindowMetricsColorsDelegateToSharedThemePalette() {
        for isDark in [false, true] {
            let palette = CrossPasteTheme.resolve(isDark: isDark).palette
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .text, isDark: isDark)),
                palette.pasteTypeSideBar.text
            )
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .image, isDark: isDark)),
                palette.pasteTypeSideBar.image
            )
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .file, isDark: isDark)),
                palette.pasteTypeSideBar.file
            )
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .unknown, isDark: isDark)),
                isDark ? 0xFF4A_5568 : 0xFFE2_E8F0
            )

            let textIcon = SearchWindowMetrics.defaultTypeIconColors(for: .text, isDark: isDark)
            XCTAssertEqual(UInt32(bitPattern: textIcon.foregroundArgb), palette.pasteTypeIcons.text.color)
            XCTAssertEqual(UInt32(bitPattern: textIcon.backgroundArgb), palette.pasteTypeIcons.text.bgColor)

            let unknownIcon = SearchWindowMetrics.defaultTypeIconColors(for: .unknown, isDark: isDark)
            XCTAssertEqual(UInt32(bitPattern: unknownIcon.foregroundArgb), palette.pasteTypeIcons.text.color)
            XCTAssertEqual(UInt32(bitPattern: unknownIcon.backgroundArgb), palette.pasteTypeIcons.text.bgColor)
        }
    }

    @MainActor
    func testLanguageMenuPresenterMarksCurrentLocaleAndInvokesSelection() {
        _ = NSApplication.shared
        let locales = CrossPasteFFI.supportedLocales()
        var selectedCode: String?
        let (menu, target) = LanguageMenuPresenter.buildMenu(
            locales: locales,
            currentLocale: "zh"
        ) { code in
            selectedCode = code
        }

        XCTAssertEqual(menu.items.count, locales.count)
        let checked = menu.items.filter { $0.state == .on }
        XCTAssertEqual(checked.count, 1)
        XCTAssertEqual(checked.first?.representedObject as? String, "zh")

        let englishIndex = menu.items.firstIndex { ($0.representedObject as? String) == "en" }
        XCTAssertNotNil(englishIndex)
        withExtendedLifetime(target) {
            if let englishIndex {
                menu.performActionForItem(at: englishIndex)
            }
        }
        XCTAssertEqual(selectedCode, "en")
    }

    @MainActor
    func testLanguageMenuPopupOriginAlignsToTrailingBottomEdge() {
        let bounds = NSRect(x: 0, y: 0, width: 408, height: 60)

        let ltrUnflipped = LanguageMenuPresenter.popupOrigin(
            anchorBounds: bounds,
            isFlipped: false,
            menuWidth: 120,
            isRTL: false
        )
        XCTAssertEqual(ltrUnflipped, NSPoint(x: 280, y: 0))

        let ltrFlipped = LanguageMenuPresenter.popupOrigin(
            anchorBounds: bounds,
            isFlipped: true,
            menuWidth: 120,
            isRTL: false
        )
        XCTAssertEqual(ltrFlipped, NSPoint(x: 280, y: 60))

        let rtlUnflipped = LanguageMenuPresenter.popupOrigin(
            anchorBounds: bounds,
            isFlipped: false,
            menuWidth: 120,
            isRTL: true
        )
        XCTAssertEqual(rtlUnflipped, NSPoint(x: 8, y: 0))
    }
}
