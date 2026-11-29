import AppKit
import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class CardDisplayParityTests: XCTestCase {
    // MARK: - Color Hex Formatting (1:1 with PasteColor.toHexString)

    func testKotlinColorHexStringAlwaysOutputsEightDigitRgbaUppercase() {
        let opaqueOrange = Int32(bitPattern: 0xFFFF_8000)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: opaqueOrange), "#FF8000FF")

        let halfAlphaBlue = Int32(bitPattern: 0x801A_2B3C)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: halfAlphaBlue), "#1A2B3C80")

        let transparentBlack = Int32(bitPattern: 0x0000_0000)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: transparentBlack), "#00000000")

        let pureWhite = Int32(bitPattern: 0xFFFF_FFFF)
        XCTAssertEqual(ColorFormatting.kotlinColorHexString(fromArgb: pureWhite), "#FFFFFFFF")
    }

    // MARK: - CardColorAccessibility (1:1 with ColorAccessibility.kt + RichTextSidePreviewView.kt)

    func testColorAccessibilityLuminanceAndBestTextColorMatchKotlin() {
        XCTAssertEqual(CardColorAccessibility.relativeLuminance(argb: 0xFF00_0000), 0.0, accuracy: 0.0001)
        XCTAssertEqual(CardColorAccessibility.relativeLuminance(argb: 0xFFFF_FFFF), 1.0, accuracy: 0.0001)
        XCTAssertTrue(CardColorAccessibility.isDarkColor(argb: 0xFF1E_1E1E))
        XCTAssertFalse(CardColorAccessibility.isDarkColor(argb: 0xFFF5_F5F5))

        // Standard light and dark backgrounds pick pure black / pure white.
        XCTAssertEqual(
            CardColorAccessibility.bestTextColorArgb(forBackgroundArgb: 0xFFFF_FFFF),
            CardColorAccessibility.blackArgb
        )
        XCTAssertEqual(
            CardColorAccessibility.bestTextColorArgb(forBackgroundArgb: 0xFF10_1010),
            CardColorAccessibility.whiteArgb
        )

        // Mid-luminance gray (~0.45 luminance, #B4B4B4): contrast with black > 4.5 (10.0:1), with white < 4.5.
        let midLightGray: UInt32 = 0xFFB4_B4B4
        let lum = CardColorAccessibility.relativeLuminance(argb: midLightGray)
        XCTAssertTrue(lum >= 0.4 && lum <= 0.6, "Expected luminance in [0.4, 0.6], got \(lum)")
        XCTAssertEqual(
            CardColorAccessibility.bestTextColorArgb(forBackgroundArgb: midLightGray),
            CardColorAccessibility.blackArgb
        )
    }

    func testResolveRichTextColorsMatchesKotlinThemePolarityAndAlphaCompositing() {
        let lightTheme = CrossPasteTheme.resolve(themeMode: .light, systemColorScheme: .light)
        let darkTheme = CrossPasteTheme.resolve(themeMode: .dark, systemColorScheme: .dark)

        // No background or alpha == 0 falls back to theme background + onBackground.
        let lightDefault = CardColorAccessibility.resolveRichTextColors(richBackgroundArgb: nil, theme: lightTheme)
        XCTAssertEqual(lightDefault.backgroundArgb, lightTheme.palette.scheme.background)
        XCTAssertEqual(lightDefault.textArgb, lightTheme.palette.scheme.onBackground)

        let transparentBg = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0x00FF_0000),
            theme: darkTheme
        )
        XCTAssertEqual(transparentBg.backgroundArgb, darkTheme.palette.scheme.background)
        XCTAssertEqual(transparentBg.textArgb, darkTheme.palette.scheme.onBackground)

        // Dark extracted background inside a light theme inverts text to light theme's `background`.
        let darkCodeInLight = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
            theme: lightTheme
        )
        XCTAssertEqual(darkCodeInLight.backgroundArgb, 0xFF1E_1E1E)
        XCTAssertEqual(darkCodeInLight.textArgb, lightTheme.palette.scheme.background)

        // Same dark extracted background inside a dark theme keeps `onBackground`.
        let darkCodeInDark = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
            theme: darkTheme
        )
        XCTAssertEqual(darkCodeInDark.backgroundArgb, 0xFF1E_1E1E)
        XCTAssertEqual(darkCodeInDark.textArgb, darkTheme.palette.scheme.onBackground)

        // Translucent background is alpha-composited over theme background to produce an opaque color.
        let translucent = CardColorAccessibility.resolveRichTextColors(
            richBackgroundArgb: Int32(bitPattern: 0x8000_0000),
            theme: lightTheme
        )
        XCTAssertEqual((translucent.backgroundArgb >> 24) & 0xFF, 0xFF)
        XCTAssertNotEqual(translucent.backgroundArgb, 0xFF00_0000)
        XCTAssertNotEqual(translucent.backgroundArgb, lightTheme.palette.scheme.background)
    }

    // MARK: - UrlMiddleEllipsisFormatter (1:1 with Kotlin UrlUtils.kt)

    func testUrlSchemeStrippingAndMiddleEllipsis() {
        XCTAssertEqual(
            UrlMiddleEllipsisFormatter.removeUrlScheme("https://crosspaste.com/docs/intro"),
            "crosspaste.com/docs/intro"
        )
        XCTAssertEqual(
            UrlMiddleEllipsisFormatter.removeUrlScheme("http://example.org:8080/a"),
            "example.org:8080/a"
        )
        XCTAssertEqual(
            UrlMiddleEllipsisFormatter.removeUrlScheme("crosspaste.com/no-scheme"),
            "crosspaste.com/no-scheme"
        )

        let formatter = UrlMiddleEllipsisFormatter(countLimit: 32)
        let font = NSFont.systemFont(ofSize: 12, weight: .regular)

        // Short URL stays intact without ellipsis.
        let shortFormatted = formatter.format(
            url: "https://crosspaste.com/docs",
            maxLines: 2,
            availableWidth: 236,
            font: font
        )
        XCTAssertEqual(shortFormatted, "crosspaste.com/docs")

        // Single-line long URL keeps host prefix + middle ellipsis + trailing segment.
        let longUrl = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/132/files#diff-abcdefgh1234567890"
        let singleLine = formatter.format(
            url: longUrl,
            maxLines: 1,
            availableWidth: 236,
            font: font
        )
        XCTAssertTrue(singleLine.contains("…"), "Expected middle ellipsis in: \(singleLine)")
        XCTAssertTrue(singleLine.hasPrefix("github.com/"), "Expected host prefix in: \(singleLine)")
        XCTAssertTrue(singleLine.hasSuffix("7890"), "Expected trailing suffix in: \(singleLine)")

        // Two-line long URL preserves more context than single-line and keeps both prefix & suffix.
        let veryLongUrl = "https://docs.crosspaste.com/en/guides/clipboard/synchronization/architecture/deep/nested/path/with/many/segments/final-endpoint.html"
        let twoLine = formatter.format(
            url: veryLongUrl,
            maxLines: 2,
            availableWidth: 236,
            font: font
        )
        let oneLineSame = formatter.format(
            url: veryLongUrl,
            maxLines: 1,
            availableWidth: 236,
            font: font
        )
        XCTAssertTrue(twoLine.contains("…"))
        XCTAssertTrue(twoLine.hasPrefix("docs.crosspaste.com/"))
        XCTAssertTrue(twoLine.hasSuffix(".html"))
        XCTAssertGreaterThan(twoLine.count, oneLineSame.count)

        // CJK + emoji URL handles grapheme boundaries cleanly at card width (236 pt).
        let unicodeUrl = "https://example.com/文档/剪贴板/测试/🚀🎉/非常非常长的路径名称/结尾文件名.md"
        let unicodeSingle = formatter.format(
            url: unicodeUrl,
            maxLines: 1,
            availableWidth: 236,
            font: font
        )
        XCTAssertTrue(unicodeSingle.contains("…"))
        XCTAssertTrue(unicodeSingle.hasPrefix("example.com/"))
        XCTAssertTrue(unicodeSingle.hasSuffix(".md"))
    }

    // MARK: - FileCardDisplayInfo & FileCardMetadataCache (1:1 with FileBottomSolid.kt)

    func testFileCardDisplayInfoMatchesKotlinSingleFolderAndMultiFileRules() {
        let inFolder: (String) -> String = { "In \($0)" }

        // Single regular file with stat metadata.
        let singleFile = FileCardDisplayInfo.resolve(
            fileCount: 1,
            primaryFileName: "report.pdf",
            primaryFilePath: "/tmp/report.pdf",
            preview: "report.pdf",
            externalFolderName: nil,
            fallbackSizeBytes: 0,
            metadata: FileCardMetadata(isDirectory: false, fileSizeBytes: 1536),
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertEqual(singleFile.title, "report.pdf")
        XCTAssertEqual(singleFile.subtitle, "1.5 KB")

        // Single regular file with external folder composes "In <folder> · <size>".
        let singleExternal = FileCardDisplayInfo.resolve(
            fileCount: 1,
            primaryFileName: "report.pdf",
            primaryFilePath: "/Users/test/Downloads/report.pdf",
            preview: "report.pdf",
            externalFolderName: "Downloads",
            fallbackSizeBytes: 1024 * 1024,
            metadata: nil,
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertEqual(singleExternal.title, "report.pdf")
        XCTAssertEqual(singleExternal.subtitle, "In Downloads · 1 MB")

        // Single folder shows localized "Folder" instead of byte size.
        let singleFolder = FileCardDisplayInfo.resolve(
            fileCount: 1,
            primaryFileName: "Projects",
            primaryFilePath: "/Users/test/Projects",
            preview: "Projects",
            externalFolderName: "Desktop",
            fallbackSizeBytes: 4096,
            metadata: FileCardMetadata(isDirectory: true, fileSizeBytes: nil),
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertEqual(singleFolder.title, "Projects")
        XCTAssertEqual(singleFolder.subtitle, "In Desktop · Folder")

        // Multiple files omit title (showing comma-joined list across 2 lines in subtitle).
        let multiFile = FileCardDisplayInfo.resolve(
            fileCount: 3,
            primaryFileName: "a.txt",
            primaryFilePath: "/tmp/a.txt",
            preview: "a.txt, b.txt, c.txt",
            externalFolderName: "Work",
            fallbackSizeBytes: 999,
            metadata: nil,
            folderLabel: "Folder",
            inFolderFormatter: inFolder
        )
        XCTAssertNil(multiFile.title)
        XCTAssertEqual(multiFile.subtitle, "In Work · a.txt, b.txt, c.txt")
    }

    func testFileCardMetadataCacheReadsRealFileAndDirectoryOffMainThread() throws {
        let tmpDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-file-meta-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmpDir) }

        let fileUrl = tmpDir.appendingPathComponent("sample.bin")
        try Data(repeating: 0xAB, count: 2048).write(to: fileUrl)

        let cache = FileCardMetadataCache(countLimit: 16)
        let fileExp = expectation(description: "Read file metadata")
        let dirExp = expectation(description: "Read directory metadata")

        cache.loadMetadata(forPath: fileUrl.path) { metadata in
            XCTAssertEqual(metadata, FileCardMetadata(isDirectory: false, fileSizeBytes: 2048))
            XCTAssertEqual(cache.cachedMetadata(forPath: fileUrl.path), metadata)
            fileExp.fulfill()
        }

        cache.loadMetadata(forPath: tmpDir.path) { metadata in
            XCTAssertEqual(metadata, FileCardMetadata(isDirectory: true, fileSizeBytes: nil))
            XCTAssertEqual(cache.cachedMetadata(forPath: tmpDir.path), metadata)
            dirExp.fulfill()
        }

        wait(for: [fileExp, dirExp], timeout: 5.0)
    }

    // MARK: - BottomGradientView & RichTextPreviewCache

    func testBottomGradientViewPreservesKotlinColorAndProtectsMidGrayContrast() {
        let lightColor = BottomGradientView.resolvedTextColor(forBackgroundArgb: 0xFFFF_FFFF)
        let darkColor = BottomGradientView.resolvedTextColor(forBackgroundArgb: 0xFF1C_1B1F)
        let expectedDefault = Color(argb: BottomGradientView.defaultTextArgb)
        XCTAssertEqual(lightColor, expectedDefault)
        XCTAssertEqual(darkColor, expectedDefault)

        // Mid-gray (#808080, luminance ~0.216) switches to higher-contrast ink so label stays legible.
        let midGrayColor = BottomGradientView.resolvedTextColor(forBackgroundArgb: 0xFF80_8080)
        XCTAssertNotEqual(midGrayColor, expectedDefault)
    }

    func testRichTextPreviewCacheAppliesDefaultTextColorAndLineHeightMultipleToRtf() {
        let cache = RichTextPreviewCache()
        let exp = expectation(description: "RTF styled with default ink and 1.25x line height")
        let rtf = #"{\rtf1\ansi Plain RTF body}"#
        let lightInk = Int32(bitPattern: 0xFFF0_F0F0)

        cache.loadAttributedString(
            cacheKey: "rtf-parity-default-ink",
            html: nil,
            rtf: rtf,
            fontSize: 14,
            fontFamily: nil,
            defaultTextColorArgb: lightInk
        ) { attributed in
            guard let attributed else {
                XCTFail("Expected non-nil attributed string")
                exp.fulfill()
                return
            }
            XCTAssertTrue(attributed.string.contains("Plain RTF body"))
            let fg = attributed.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
            let srgb = fg?.usingColorSpace(.sRGB)
            XCTAssertNotNil(srgb)
            if let srgb {
                XCTAssertEqual(srgb.redComponent, 240.0 / 255.0, accuracy: 0.02)
                XCTAssertEqual(srgb.greenComponent, 240.0 / 255.0, accuracy: 0.02)
                XCTAssertEqual(srgb.blueComponent, 240.0 / 255.0, accuracy: 0.02)
            }
            let para = attributed.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
            XCTAssertEqual(para?.lineHeightMultiple ?? 0, 1.25, accuracy: 0.01)
            exp.fulfill()
        }

        wait(for: [exp], timeout: 5.0)
    }

    // MARK: - Pixel / Snapshot Smoke Tests for All 6 Card Types

    @MainActor
    func testAllSixCardTypesRenderValidSnapshotsInLightAndDarkThemes() throws {
        let metrics = SearchWindowMetrics()
        let colorSchemes: [ColorScheme] = [.light, .dark]

        let cards: [(String, PasteCardViewModel, FileCardMetadata?, NSImage?)] = [
            (
                "text",
                makeCard(id: 101, kind: .text, preview: "Hello CrossPaste\nLine 2", charCount: 23),
                nil,
                nil
            ),
            (
                "html-dark-bg",
                makeCard(
                    id: 102,
                    kind: .html,
                    preview: "const x = 42;",
                    charCount: 13,
                    richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
                    richPreviewHtml: "<p><b>const</b> x = 42;</p>"
                ),
                nil,
                nil
            ),
            (
                "rtf",
                makeCard(
                    id: 103,
                    kind: .rtf,
                    preview: "Styled RTF note",
                    charCount: 15,
                    richPreviewRtf: #"{\rtf1\ansi Styled RTF note}"#
                ),
                nil,
                nil
            ),
            (
                "color-opaque",
                makeCard(
                    id: 104,
                    kind: .color,
                    preview: "#336699",
                    colorArgb: Int32(bitPattern: 0xFF33_6699)
                ),
                nil,
                nil
            ),
            (
                "color-translucent",
                makeCard(
                    id: 105,
                    kind: .color,
                    preview: "#33669980",
                    colorArgb: Int32(bitPattern: 0x8033_6699)
                ),
                nil,
                nil
            ),
            (
                "url-fallback",
                makeCard(
                    id: 106,
                    kind: .url,
                    preview: "https://crosspaste.com/docs/guides/sync",
                    urlTitle: "CrossPaste Docs",
                    urlRaw: "https://crosspaste.com/docs/guides/sync"
                ),
                nil,
                nil
            ),
            (
                "file-single",
                makeCard(
                    id: 107,
                    kind: .file,
                    preview: "archive.zip",
                    fileCount: 1,
                    primaryFileName: "archive.zip",
                    primaryFilePath: "/tmp/archive.zip",
                    externalFolderName: "Downloads",
                    sizeBytes: 4096
                ),
                FileCardMetadata(isDirectory: false, fileSizeBytes: 4096),
                nil
            ),
            (
                "file-folder",
                makeCard(
                    id: 108,
                    kind: .file,
                    preview: "Workspace",
                    fileCount: 1,
                    primaryFileName: "Workspace",
                    primaryFilePath: "/tmp/Workspace"
                ),
                FileCardMetadata(isDirectory: true, fileSizeBytes: nil),
                nil
            ),
            (
                "file-multi",
                makeCard(
                    id: 109,
                    kind: .file,
                    preview: "one.txt, two.txt, three.txt",
                    fileCount: 3,
                    primaryFileName: "one.txt",
                    primaryFilePath: "/tmp/one.txt"
                ),
                nil,
                nil
            ),
            (
                "file-video-fallback",
                makeCard(
                    id: 110,
                    kind: .file,
                    preview: "demo.mp4",
                    fileCount: 1,
                    primaryFileName: "demo.mp4",
                    primaryFilePath: "/tmp/demo.mp4",
                    sizeBytes: 1_500_000
                ),
                FileCardMetadata(isDirectory: false, fileSizeBytes: 1_500_000),
                nil
            ),
        ]

        for scheme in colorSchemes {
            for (label, card, fileMeta, videoThumb) in cards {
                let row = makeRowView(card: card, metrics: metrics)
                let snapshot = row.renderDragSnapshotImage(
                    colorScheme: scheme,
                    displayScale: 1.0,
                    videoThumbnail: videoThumb,
                    fileMetadata: fileMeta
                )
                XCTAssertNotNil(snapshot, "Expected non-nil snapshot for \(label) (dark=\(scheme == .dark))")
                if let snapshot {
                    XCTAssertEqual(snapshot.size.width, metrics.cardSize, accuracy: 0.5)
                    XCTAssertEqual(snapshot.size.height, metrics.cardSize, accuracy: 0.5)
                }
            }
        }

        // Pixel assertion: HTML card with dark extracted background (#1E1E1E) keeps dark body in light theme.
        let darkHtmlCard = makeCard(
            id: 201,
            kind: .html,
            preview: "code",
            charCount: 4,
            richBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E)
        )
        let htmlSnap = try XCTUnwrap(
            makeRowView(card: darkHtmlCard, metrics: metrics)
                .renderDragSnapshotImage(colorScheme: .light, displayScale: 1.0)
        )
        let bodyPixel = try pixelRGBA(in: htmlSnap, x: 220, y: 120)
        XCTAssertLessThan(Int(bodyPixel.r), 60, "Expected dark extracted HTML background pixel, got \(bodyPixel)")
        XCTAssertLessThan(Int(bodyPixel.g), 60)
        XCTAssertLessThan(Int(bodyPixel.b), 60)

        // Pixel assertion: Color card renders opaque #336699 across content area.
        let colorCard = makeCard(
            id: 202,
            kind: .color,
            preview: "#336699",
            colorArgb: Int32(bitPattern: 0xFF33_6699)
        )
        let colorSnap = try XCTUnwrap(
            makeRowView(card: colorCard, metrics: metrics)
                .renderDragSnapshotImage(colorScheme: .light, displayScale: 1.0)
        )
        let colorPixel = try pixelRGBA(in: colorSnap, x: 20, y: 100)
        XCTAssertEqual(Int(colorPixel.r), 0x33, accuracy: 12)
        XCTAssertEqual(Int(colorPixel.g), 0x66, accuracy: 12)
        XCTAssertEqual(Int(colorPixel.b), 0x99, accuracy: 12)
    }

    // MARK: - Helpers

    private func makeCard(
        id: Int64,
        kind: PasteKind,
        preview: String,
        title: String? = nil,
        thumbnailPath: String? = nil,
        colorArgb: Int32? = nil,
        fileCount: UInt32? = nil,
        charCount: UInt32? = nil,
        urlTitle: String? = nil,
        urlRaw: String? = nil,
        primaryFileName: String? = nil,
        primaryFilePath: String? = nil,
        externalFolderName: String? = nil,
        richBackgroundArgb: Int32? = nil,
        richPreviewHtml: String? = nil,
        richPreviewRtf: String? = nil,
        sizeBytes: Int64 = 0
    ) -> PasteCardViewModel {
        PasteCardViewModel(
            id: id,
            createdAtMs: 1_700_000_000_000,
            kind: kind,
            preview: preview,
            title: title,
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: thumbnailPath,
            colorArgb: colorArgb,
            fileCount: fileCount,
            charCount: charCount,
            urlTitle: urlTitle,
            urlRaw: urlRaw,
            primaryFileName: primaryFileName,
            primaryFilePath: primaryFilePath,
            externalFolderName: externalFolderName,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: richBackgroundArgb,
            richPreviewHtml: richPreviewHtml,
            richPreviewRtf: richPreviewRtf,
            sizeBytes: sizeBytes,
            favorite: false,
            isRemote: false,
            isLoading: false
        )
    }

    @MainActor
    private func makeRowView(card: PasteCardViewModel, metrics: SearchWindowMetrics) -> PasteCardRowView {
        PasteCardRowView(
            card: card,
            index: 0,
            metrics: metrics,
            isSelected: false,
            showTop9: false,
            relativeTime: "1m ago",
            tags: [],
            onSelect: {},
            onDoubleTap: {},
            onCopy: {},
            onPaste: { _ in },
            onOpenDetail: {},
            onToggleTag: { _ in },
            onDelete: {}
        )
    }

    private func pixelRGBA(
        in image: NSImage,
        x: Int,
        y: Int
    ) throws -> (r: UInt8, g: UInt8, b: UInt8, a: UInt8) {
        let cg = try XCTUnwrap(image.cgImage(forProposedRect: nil, context: nil, hints: nil))
        let width = cg.width
        let height = cg.height
        XCTAssertTrue((0 ..< width).contains(x), "x=\(x) out of bounds \(width)")
        XCTAssertTrue((0 ..< height).contains(y), "y=\(y) out of bounds \(height)")
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let ctx = try XCTUnwrap(CGContext(
            data: &bytes,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        ctx.draw(cg, in: CGRect(x: 0, y: 0, width: width, height: height))
        let offset = (y * width + x) * 4
        return (bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3])
    }
}
