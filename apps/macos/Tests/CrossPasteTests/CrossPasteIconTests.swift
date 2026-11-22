import AppKit
import CrossPasteCore
import XCTest

final class CrossPasteIconTests: XCTestCase {
    func testAllMonochromeIconsParseIntoNonEmptyNormalizedPaths() {
        var fillCount = 0
        var strokeCount = 0
        var multicolorCount = 0

        for icon in CrossPasteIcon.allCases {
            switch icon.renderMode {
            case let .monochromeFill(pathData):
                fillCount += 1
                let path = SVGPathParser.parse(pathData)
                XCTAssertFalse(path.isEmpty, "Expected non-empty path for \(icon.rawValue)")
                let bounds = path.boundingBoxOfPath
                XCTAssertGreaterThan(bounds.width, 0, "Expected non-zero width for \(icon.rawValue)")
                XCTAssertGreaterThan(bounds.height, 0, "Expected non-zero height for \(icon.rawValue)")
                XCTAssertGreaterThanOrEqual(bounds.minX, -1.0, "Normalized minX out of range for \(icon.rawValue)")
                XCTAssertGreaterThanOrEqual(bounds.minY, -1.0, "Normalized minY out of range for \(icon.rawValue)")
                XCTAssertLessThanOrEqual(bounds.maxX, 25.0, "Normalized maxX out of range for \(icon.rawValue)")
                XCTAssertLessThanOrEqual(bounds.maxY, 25.0, "Normalized maxY out of range for \(icon.rawValue)")

            case let .monochromeStroke(pathData, strokeWidth):
                strokeCount += 1
                XCTAssertGreaterThan(strokeWidth, 0, "Expected positive stroke width for \(icon.rawValue)")
                let path = SVGPathParser.parse(pathData)
                XCTAssertFalse(path.isEmpty, "Expected non-empty stroke path for \(icon.rawValue)")

            case let .multicolor(svgMarkup):
                multicolorCount += 1
                XCTAssertTrue(svgMarkup.contains("<svg"), "Expected SVG markup for \(icon.rawValue)")
            }
        }

        XCTAssertGreaterThanOrEqual(fillCount, 100)
        XCTAssertEqual(strokeCount, 5)
        XCTAssertEqual(multicolorCount, 6)
        XCTAssertEqual(fillCount + strokeCount + multicolorCount, CrossPasteIcon.allCases.count)
    }

    func testMaterialRoundedAndFilledVariantsAreDistinct() {
        XCTAssertNotEqual(CrossPasteIcon.pushPin.renderMode, CrossPasteIcon.pushPinFilled.renderMode)
        XCTAssertNotEqual(CrossPasteIcon.info.renderMode, CrossPasteIcon.infoFilled.renderMode)
        XCTAssertNotEqual(CrossPasteIcon.warning.renderMode, CrossPasteIcon.warningFilled.renderMode)
    }

    func testNSImageRenderingForMonochromeAndMulticolorIcons() {
        let searchImg = CrossPasteIcon.search.nsImage(size: 20)
        XCTAssertNotNil(searchImg)
        XCTAssertTrue(searchImg?.isTemplate == true)
        XCTAssertEqual(searchImg?.size, NSSize(width: 20, height: 20))

        let tinted = CrossPasteIcon.pushPinFilled.nsImage(size: 16, tintColor: .systemBlue)
        XCTAssertNotNil(tinted)
        XCTAssertTrue(tinted?.isTemplate == false)

        let strokeImg = CrossPasteIcon.layout.nsImage(size: 18)
        XCTAssertNotNil(strokeImg)
        XCTAssertTrue(strokeImg?.isTemplate == true)

        let logoImg = CrossPasteIcon.appLogo.nsImage(size: 24)
        XCTAssertNotNil(logoImg, "Multicolor SVG should render on macOS")
    }
}
