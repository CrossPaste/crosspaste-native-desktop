@testable import CrossPasteCore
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

    func testFontURIRoundTripMatchesKotlinSystemScheme() {
        XCTAssertEqual(CrossPasteFontResolver.systemFontURI(forFamily: "Helvetica Neue"), "system:Helvetica%20Neue")
        XCTAssertEqual(CrossPasteFontResolver.systemFontURI(forFamily: ""), "")

        XCTAssertNil(CrossPasteFontResolver.familyName(fromURI: ""))
        XCTAssertEqual(CrossPasteFontResolver.familyName(fromURI: "system:Helvetica%20Neue"), "Helvetica Neue")
        XCTAssertEqual(CrossPasteFontResolver.familyName(fromURI: "system:PingFang%20SC"), "PingFang SC")
        XCTAssertEqual(CrossPasteFontResolver.familyName(fromURI: "Menlo"), "Menlo")
        XCTAssertNil(CrossPasteFontResolver.familyName(fromURI: "file:///tmp/custom.ttf"))
        XCTAssertNil(CrossPasteFontResolver.familyName(fromURI: "resource:fonts/app.ttf"))

        XCTAssertEqual(CrossPasteFontResolver.displayName(forURI: ""), "Default")
        XCTAssertEqual(CrossPasteFontResolver.displayName(forURI: "system:Helvetica%20Neue"), "Helvetica Neue")
    }

    func testSelectableFontsStartsWithDefaultAndExcludesPrivateFonts() {
        let fonts = CrossPasteFontResolver.selectableFonts()
        XCTAssertGreaterThan(fonts.count, 1)
        XCTAssertEqual(fonts.first, .systemDefault)
        XCTAssertTrue(fonts.dropFirst().allSatisfy { !($0.familyName?.hasPrefix(".") ?? true) })

        let resolved = CrossPasteFontResolver.resolveOption(
            forURI: "system:helvetica%20neue",
            availableFonts: fonts
        )
        if fonts.contains(where: { $0.familyName == "Helvetica Neue" }) {
            XCTAssertEqual(resolved.familyName, "Helvetica Neue")
        }

        let unknown = CrossPasteFontResolver.resolveOption(
            forURI: "system:NonExistentCrossPasteFontXYZ",
            availableFonts: fonts
        )
        XCTAssertEqual(unknown, .systemDefault)
    }

    func testResolveThemePropagatesFontFamily() {
        let withFont = CrossPasteTheme.resolve(
            themeMode: .dark,
            systemColorScheme: .light,
            fontURI: "system:Helvetica%20Neue"
        )
        XCTAssertTrue(withFont.isDark)
        XCTAssertEqual(withFont.fontFamily, "Helvetica Neue")

        let defaultFont = CrossPasteTheme.resolve(
            themeMode: .light,
            systemColorScheme: .dark,
            fontURI: ""
        )
        XCTAssertFalse(defaultFont.isDark)
        XCTAssertNil(defaultFont.fontFamily)
    }

    @MainActor
    func testFontMenuPresenterMarksCurrentFontAndInvokesSelection() {
        _ = NSApplication.shared
        let options = [
            CrossPasteFontOption.systemDefault,
            CrossPasteFontOption(
                id: "system:Helvetica%20Neue",
                uri: "system:Helvetica%20Neue",
                name: "Helvetica Neue",
                familyName: "Helvetica Neue"
            ),
            CrossPasteFontOption(
                id: "system:Menlo",
                uri: "system:Menlo",
                name: "Menlo",
                familyName: "Menlo"
            ),
        ]

        var selectedURI: String?
        let (menu, target) = FontMenuPresenter.buildMenu(
            fonts: options,
            currentFontURI: "system:Helvetica%20Neue"
        ) { uri in
            selectedURI = uri
        }

        XCTAssertEqual(menu.items.count, options.count)
        let checked = menu.items.filter { $0.state == .on }
        XCTAssertEqual(checked.count, 1)
        XCTAssertEqual(checked.first?.representedObject as? String, "system:Helvetica%20Neue")
        XCTAssertNotNil(menu.items[1].attributedTitle)

        withExtendedLifetime(target) {
            menu.performActionForItem(at: 2)
        }
        XCTAssertEqual(selectedURI, "system:Menlo")
    }

    @MainActor
    func testSettingsStoreUpdatesFontAndPastePanelSettings() {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertEqual(store.snapshot.font, "")
        XCTAssertFalse(store.snapshot.showPastePanelButton)
        XCTAssertEqual(store.snapshot.pastePanelButtonSize, .normal)

        XCTAssertTrue(
            store.update(
                SettingsPatch(
                    font: "system:Helvetica%20Neue",
                    showPastePanelButton: true,
                    pastePanelButtonSize: .small
                )
            )
        )

        XCTAssertEqual(store.snapshot.font, "system:Helvetica%20Neue")
        XCTAssertTrue(store.snapshot.showPastePanelButton)
        XCTAssertEqual(store.snapshot.pastePanelButtonSize, .small)
    }

    @MainActor
    func testThemeModeSliderThumbAlignsInLTRAndRTL() {
        _ = NSApplication.shared
        let theme = CrossPasteTheme.light
        let expectedPrimary = NSColor(argb: theme.palette.scheme.primary)
            .usingColorSpace(.sRGB)!
        let expectedTrack = NSColor(argb: theme.palette.scheme.surfaceContainerHighest)
            .usingColorSpace(.sRGB)!

        func colorDistance(_ a: NSColor, _ b: NSColor) -> CGFloat {
            let dr = a.redComponent - b.redComponent
            let dg = a.greenComponent - b.greenComponent
            let db = a.blueComponent - b.blueComponent
            return sqrt(dr * dr + dg * dg + db * db)
        }

        func sampleIsCloserToPrimary(_ cgImage: CGImage, x: Int, y: Int) -> Bool {
            guard let rep = NSBitmapImageRep(cgImage: cgImage).colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else {
                return false
            }
            return colorDistance(rep, expectedPrimary) < colorDistance(rep, expectedTrack)
        }

        // Cell centers in a 142x32 slider (trackPadding=2, cellWidth=46): x = 25, 71, 117; sample near top edge (y = 5) away from the centered icon.
        let cellSampleXs = [25, 71, 117]
        let modes: [ThemeMode] = [.light, .system, .dark]

        for direction in [SwiftUI.LayoutDirection.leftToRight, SwiftUI.LayoutDirection.rightToLeft] {
            for (index, mode) in modes.enumerated() {
                let view = ThemeModeSlider(selectedMode: mode) { _ in }
                    .environment(\.crossPasteTheme, theme)
                    .environment(\.layoutDirection, direction)
                let renderer = ImageRenderer(content: view)
                renderer.scale = 1.0
                guard let cgImage = renderer.cgImage else {
                    XCTFail("Failed to render ThemeModeSlider for \(mode) in \(direction)")
                    continue
                }
                let expectedCell = direction == .leftToRight ? index : (modes.count - 1 - index)
                for (cellIdx, sampleX) in cellSampleXs.enumerated() {
                    let isPrimary = sampleIsCloserToPrimary(cgImage, x: sampleX, y: 5)
                    XCTAssertEqual(
                        isPrimary,
                        cellIdx == expectedCell,
                        "Expected thumb at cell \(expectedCell) for \(mode) in \(direction), checked cell \(cellIdx)"
                    )
                }
            }
        }
    }

    @MainActor
    func testContinuousIntegerStepSliderStepsByOneAndPersistsOnArrowKey() throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(settingsStore.update(SettingsPatch(searchWindowHeight: 320)))

        var previewedHeights: [CGFloat] = []
        let hostingView = NSHostingView(
            rootView: AppearanceSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                onPreviewSearchWindowHeight: { previewedHeights.append($0) },
                onEndSearchWindowHeightPreview: {}
            )
            .environment(\.crossPasteTheme, .light)
            .frame(width: 440, height: 600)
        )
        hostingView.layoutSubtreeIfNeeded()

        func findSlider(in view: NSView) -> ContinuousIntegerStepSlider? {
            if let slider = view as? ContinuousIntegerStepSlider {
                return slider
            }
            for subview in view.subviews {
                if let found = findSlider(in: subview) {
                    return found
                }
            }
            return nil
        }

        let slider = try XCTUnwrap(findSlider(in: hostingView))
        XCTAssertEqual(slider.numberOfTickMarks, 0)
        XCTAssertFalse(slider.allowsTickMarkValuesOnly)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 320)

        let rightArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 124
            )
        )
        slider.keyDown(with: rightArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 321)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 321)
        XCTAssertEqual(previewedHeights.last, 321)

        let leftArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 123
            )
        )
        slider.keyDown(with: leftArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 320)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 320)
    }

    @MainActor
    func testNativeHeightSliderMirrorsInRTLEnvironment() throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(settingsStore.update(SettingsPatch(searchWindowHeight: 320)))

        let hostingView = NSHostingView(
            rootView: AppearanceSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                onPreviewSearchWindowHeight: { _ in },
                onEndSearchWindowHeightPreview: {}
            )
            .environment(\.crossPasteTheme, .light)
            .environment(\.layoutDirection, SwiftUI.LayoutDirection.rightToLeft)
            .frame(width: 440, height: 600)
        )
        hostingView.layoutSubtreeIfNeeded()

        func findSlider(in view: NSView) -> ContinuousIntegerStepSlider? {
            if let slider = view as? ContinuousIntegerStepSlider {
                return slider
            }
            for subview in view.subviews {
                if let found = findSlider(in: subview) {
                    return found
                }
            }
            return nil
        }

        let slider = try XCTUnwrap(findSlider(in: hostingView))
        XCTAssertEqual(slider.userInterfaceLayoutDirection, .rightToLeft)

        let rightArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 124
            )
        )
        slider.keyDown(with: rightArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 319)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 319)

        let leftArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 123
            )
        )
        slider.keyDown(with: leftArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 320)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 320)
    }

    @MainActor
    func testIMESearchFieldAppliesAndUpdatesCustomFontFromEnvironment() throws {
        _ = NSApplication.shared

        func findTextField(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField {
                return field
            }
            for subview in view.subviews {
                if let found = findTextField(in: subview) {
                    return found
                }
            }
            return nil
        }

        let hostingView = NSHostingView(
            rootView: AnyView(
                IMESearchField(
                    text: .constant(""),
                    placeholder: "Search",
                    focusToken: 0,
                    onCommand: { _ in }
                )
                .environment(\.crossPasteFontFamily, "Menlo")
                .frame(width: 240, height: 28)
            )
        )
        hostingView.layoutSubtreeIfNeeded()

        let field = try XCTUnwrap(findTextField(in: hostingView))
        XCTAssertEqual(field.font?.familyName, "Menlo")

        hostingView.rootView = AnyView(
            IMESearchField(
                text: .constant(""),
                placeholder: "Search",
                focusToken: 0,
                onCommand: { _ in }
            )
            .environment(\.crossPasteFontFamily, nil)
            .frame(width: 240, height: 28)
        )
        hostingView.layoutSubtreeIfNeeded()
        XCTAssertEqual(field.font, NSFont.systemFont(ofSize: 15, weight: .regular))
    }

    func testDialogPortFieldSanitizesDigitsWithoutRewritingOutOfRangePorts() {
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput(""), "")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("abc"), "")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("13a12b9"), "13129")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("65535"), "65535")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("70000"), "70000")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("999999"), "99999")
    }

    @MainActor
    func testDeviceOverflowMenuBuildsDestructiveRedRemoveItemAndInvokesActions() throws {
        var edited = false
        var removed = false
        let errorColor = NSColor(argb: CrossPasteTheme.light.palette.scheme.error)
        let (menu, target) = DeviceOverflowMenuPresenter.buildMenu(
            editNicknameTitle: "添加备注",
            removeDeviceTitle: "移除设备",
            errorColor: errorColor,
            onEditNickname: { edited = true },
            onRemoveDevice: { removed = true }
        )

        withExtendedLifetime(target) {
            XCTAssertEqual(menu.items.count, 3)
            XCTAssertEqual(menu.items[0].title, "添加备注")
            XCTAssertTrue(menu.items[1].isSeparatorItem)
            XCTAssertEqual(menu.items[2].title, "移除设备")

            let attrTitle = menu.items[2].attributedTitle
            XCTAssertEqual(attrTitle?.string, "移除设备")
            let appliedColor = attrTitle?.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
            XCTAssertEqual(appliedColor, errorColor)
            XCTAssertEqual(menu.items[2].image?.isTemplate, false)

            menu.performActionForItem(at: 0)
            menu.performActionForItem(at: 2)
        }
        XCTAssertTrue(edited)
        XCTAssertTrue(removed)
    }

    func testTagChipPaletteMatchesKotlinEditableTagChipLightAndDark() {
        let orange: Int64 = 0xFFFF_9500
        let lightPalette = TagChipPalette.resolve(tagColor: orange, theme: .light)

        // Opaque fills flattened over light surface (#FFFFFF) so chips stay legible on glass.
        XCTAssertEqual((lightPalette.containerArgb >> 24) & 0xFF, 0xFF)
        XCTAssertEqual((lightPalette.selectedContainerArgb >> 24) & 0xFF, 0xFF)
        XCTAssertEqual(lightPalette.accentArgb, 0xFFFF_9500)
        // Light content: lerp(#FF9500, #000000, 0.5) -> #804B00 (rounded per channel).
        XCTAssertEqual(lightPalette.contentArgb, 0xFF80_4B00)
        // Light container: #FF9500 at 16% (alpha 0x29 = 41/255) composited over #FFFFFF.
        let lightR = (lightPalette.containerArgb >> 16) & 0xFF
        let lightG = (lightPalette.containerArgb >> 8) & 0xFF
        let lightB = lightPalette.containerArgb & 0xFF
        XCTAssertEqual(lightR, 0xFF)
        XCTAssertGreaterThan(lightG, 0xE0)
        XCTAssertGreaterThan(lightB, 0xCF)
        // Selected container is visibly stronger than resting container.
        XCTAssertLessThan(lightPalette.selectedContainerArgb & 0xFF, lightB)
        XCTAssertEqual((lightPalette.restBorderArgb >> 24) & 0xFF, UInt32((0.40 * 255.0).rounded()))
        XCTAssertEqual((lightPalette.closeIconArgb >> 24) & 0xFF, UInt32((0.75 * 255.0).rounded()))

        let darkPalette = TagChipPalette.resolve(tagColor: orange, theme: .dark)
        // Opaque fills flattened over dark surface (#0A0A0A).
        XCTAssertEqual((darkPalette.containerArgb >> 24) & 0xFF, 0xFF)
        XCTAssertEqual((darkPalette.selectedContainerArgb >> 24) & 0xFF, 0xFF)
        // Dark content: lerp(#FF9500, #FFFFFF, 0.35) -> lighter orange for dark-pill readability.
        let darkContentB = darkPalette.contentArgb & 0xFF
        XCTAssertGreaterThan(darkContentB, 0x50)
        XCTAssertEqual((darkPalette.restBorderArgb >> 24) & 0xFF, UInt32((0.45 * 255.0).rounded()))

        XCTAssertEqual(TagChipEdge.rest.borderWidth, 1.0)
        XCTAssertEqual(TagChipEdge.hovered.borderWidth, 1.5)
        XCTAssertEqual(TagChipEdge.selected.borderWidth, 2.0)
        XCTAssertEqual(TagChipEdge.rest.lipDepth, 0.0)
        XCTAssertEqual(TagChipEdge.hovered.lipDepth, 1.0)
        XCTAssertEqual(TagChipEdge.selected.lipDepth, 1.0)
    }

    func testSearchTopBarIconMappingAndTagChipHeightMatchKotlin() {
        XCTAssertEqual(SearchWindowMetrics.tagChipHeight, 32)
        XCTAssertGreaterThan(SearchWindowMetrics.tagAddChipMinWidth, SearchWindowMetrics.tagChipHeight)
        XCTAssertEqual(SearchWindowMetrics.icon(for: nil), .category)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .text), .title)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .unknown), .title)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .image), .image)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .file), .docs)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .url), .link)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .color), .palette)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .html), .code)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .rtf), .article)
    }

    @MainActor
    func testSearchPanelBackdropUpdatesVibrantAppearanceWithThemeMode() {
        let store = HistoryStore(pageSize: 10)
        let lifecycle = AppLifecycleController()
        let controller = FloatingPanelController(store: store, lifecycle: lifecycle)

        controller.updateThemeMode(.light)
        XCTAssertEqual(store.themeMode, .light)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)

        controller.updateThemeMode(.dark)
        XCTAssertEqual(store.themeMode, .dark)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantDark)

        let lightAqua = NSAppearance(named: .aqua)
        let darkAqua = NSAppearance(named: .darkAqua)
        XCTAssertFalse(FloatingPanelController.resolveIsDark(themeMode: .light, systemAppearance: darkAqua))
        XCTAssertTrue(FloatingPanelController.resolveIsDark(themeMode: .dark, systemAppearance: lightAqua))
        XCTAssertFalse(FloatingPanelController.resolveIsDark(themeMode: .system, systemAppearance: lightAqua))
        XCTAssertTrue(FloatingPanelController.resolveIsDark(themeMode: .system, systemAppearance: darkAqua))
    }

    @MainActor
    func testIMESearchFieldAppliesThemedTextAndPlaceholderColors() throws {
        func findTextField(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField { return field }
            for subview in view.subviews {
                if let found = findTextField(in: subview) { return found }
            }
            return nil
        }

        let textColor = NSColor(argb: CrossPasteTheme.light.palette.scheme.onSurface)
        let placeholderColor = textColor.withAlphaComponent(0.5)
        let hostView = NSHostingView(
            rootView: IMESearchField(
                text: .constant(""),
                placeholder: "搜索剪贴板",
                focusToken: 0,
                isFocused: false,
                textColor: textColor,
                placeholderColor: placeholderColor,
                cursorColor: NSColor(argb: CrossPasteTheme.light.palette.scheme.primary),
                onCommand: { _ in }
            )
        )
        hostView.frame = NSRect(x: 0, y: 0, width: 320, height: 40)
        hostView.layoutSubtreeIfNeeded()

        let field = try XCTUnwrap(findTextField(in: hostView))
        XCTAssertEqual(field.textColor, textColor)
        let attributed = try XCTUnwrap(field.placeholderAttributedString)
        XCTAssertEqual(attributed.string, "搜索剪贴板")
        let appliedColor = attributed.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
        XCTAssertEqual(appliedColor, placeholderColor)
    }
}
