import AppKit
import CrossPasteCore
import CrossPasteFFI
import XCTest

final class BubbleEditorTests: XCTestCase {
    // MARK: - Bubble Window Placement (1:1 with Kotlin BubbleWindowPlacementTest.kt)

    func testBubbleCentersOnItemWhenItFits() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: 500),
            360
        )
    }

    func testBubbleClampsToBothEdgesOfSearchWindow() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: 0),
            100
        )
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: 1280),
            900
        )
    }

    func testBubbleCentersInSearchWindowWithoutItem() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 480, itemCenterX: nil),
            500
        )
    }

    func testOversizedBubbleAlignsLeftForAnyItemPosition() {
        for center: CGFloat? in [nil, 0, 640, 1280] {
            XCTAssertEqual(
                BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 1280, bubbleWidth: 1320, itemCenterX: center),
                100
            )
            XCTAssertEqual(
                BubbleWindowMetrics.bubblePositionX(searchX: -1280, searchWidth: 1280, bubbleWidth: 1320, itemCenterX: center),
                -1280
            )
        }
    }

    func testEqualOrZeroAvailableWidthKeepsClampRangeValid() {
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 480, bubbleWidth: 480, itemCenterX: nil),
            100
        )
        XCTAssertEqual(
            BubbleWindowMetrics.bubblePositionX(searchX: 100, searchWidth: 0, bubbleWidth: 480, itemCenterX: nil),
            100
        )
    }

    func testBubbleAppKitPlacementPositionsTailFourPointsAboveCardStrip() {
        let searchFrame = NSRect(x: 0, y: 0, width: 1440, height: 332)
        let screenVisible = NSRect(x: 0, y: 0, width: 1440, height: 900)

        let centered = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: 720,
            visibleScreenFrame: screenVisible
        )
        XCTAssertEqual(centered.frame.width, 480)
        XCTAssertEqual(centered.frame.height, 372)
        XCTAssertEqual(centered.frame.minX, 480)
        // Card strip top = 332 - 64 = 268; tail tip = 268 + 4 = 272.
        XCTAssertEqual(centered.frame.minY, 272)
        XCTAssertEqual(centered.tailCenterFraction, 0.5, accuracy: 0.001)

        // Left-clamped card shifts tail left (clamped to 0.1 minimum).
        let leftClamped = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: 30,
            visibleScreenFrame: screenVisible
        )
        XCTAssertEqual(leftClamped.frame.minX, 0)
        XCTAssertEqual(leftClamped.tailCenterFraction, 0.1, accuracy: 0.001)

        // Right-clamped card shifts tail right (clamped to 0.9 maximum).
        let rightClamped = BubbleWindowMetrics.placement(
            searchFrame: searchFrame,
            itemCenterX: 1410,
            visibleScreenFrame: screenVisible
        )
        XCTAssertEqual(rightClamped.frame.minX, 960)
        XCTAssertEqual(rightClamped.tailCenterFraction, 0.9, accuracy: 0.001)
    }

    // MARK: - EditHistoryStack (1:1 with Kotlin TextEditHistoryTest.kt)

    func testEditHistoryUndoRedoAndBoundedCapacity() {
        var history = EditHistoryStack(initial: "v0", maxSize: 3)
        XCTAssertFalse(history.canUndo)
        XCTAssertFalse(history.canRedo)

        history.push("v0") // no-op duplicate
        XCTAssertFalse(history.canUndo)

        history.push("v1")
        history.push("v2")
        history.push("v3") // evicts v0 because maxSize == 3
        XCTAssertEqual(history.current, "v3")
        XCTAssertEqual(history.undo(), "v2")
        XCTAssertEqual(history.undo(), "v1")
        XCTAssertNil(history.undo())

        XCTAssertEqual(history.redo(), "v2")
        history.push("v2-branch") // discards v3
        XCTAssertFalse(history.canRedo)
        XCTAssertEqual(history.current, "v2-branch")
    }

    // MARK: - HTML Background & Ink Contrast (1:1 with PasteHtmlEditContentView.kt)

    func testHtmlEditorContrastMatchesKotlinLogic() {
        let lightTheme = CrossPasteTheme.light
        let darkTheme = CrossPasteTheme.dark

        // Dark HTML background inside Light theme flips ink to light background token.
        let darkBgInLight = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: Int32(bitPattern: 0xFF1E_1E1E),
            theme: lightTheme
        )
        XCTAssertEqual(darkBgInLight.backgroundArgb, 0xFF1E_1E1E)
        XCTAssertEqual(darkBgInLight.defaultTextArgb, lightTheme.palette.scheme.background)

        // Transparent / nil background falls back to theme background and onBackground ink.
        let transparentInDark = BubbleColorAccessibility.resolveHtmlEditorColors(
            htmlBackgroundArgb: 0,
            theme: darkTheme
        )
        XCTAssertEqual(transparentInDark.backgroundArgb, darkTheme.palette.scheme.background)
        XCTAssertEqual(transparentInDark.defaultTextArgb, darkTheme.palette.scheme.onBackground)
    }

    // MARK: - Native NSAttributedString <-> RichTextDocument Adapter (No WebKit)

    func testRichTextAdapterRoundTripsLineBreaksMarkupAndOmittedResources() {
        let html = """
        <html>
          <head><title>Ignored</title><style>p{color:red}</style></head>
          <body>
            <p>Line 1</p>
            <p><br></p>
            <p>Use &lt;b&gt;literal&lt;/b&gt; &amp; <img src="x.png"/><b>bold</b></p>
          </body>
        </html>
        """
        let doc = CrossPasteFFI.parseHtmlToRichText(html: html)
        let baseFont = NSFont.systemFont(ofSize: 15)
        let defaultColor = NSColor(argb: 0xFF11_1111)

        let attributed = RichTextAttributedAdapter.toAttributedString(
            document: doc,
            baseFont: baseFont,
            defaultTextColor: defaultColor
        )
        let roundTripped = RichTextAttributedAdapter.fromAttributedString(
            attributed,
            defaultTextColor: defaultColor
        )

        XCTAssertEqual(roundTripped, doc)
        XCTAssertEqual(
            CrossPasteFFI.richTextToPlainText(document: roundTripped),
            "Line 1\n\nUse <b>literal</b> & bold"
        )
        let serialized = CrossPasteFFI.richTextToHtml(document: roundTripped)
        XCTAssertEqual(
            serialized,
            "<p>Line 1</p><p><br></p><p>Use &lt;b&gt;literal&lt;/b&gt; &amp; <b>bold</b></p>"
        )
    }

    func testRichTextAdapterRoundTripsUnicodeEmojiAndCjkStyledRuns() {
        let inputHtml = """
        <html>
         <head>
          <meta charset="UTF-8">
          <meta http-equiv="Content-Type" content="text/html; charset=UTF-8">
         </head>
         <body>
          <p><span style="color: #1A73E8;"><b>免费核心功能</b></span>：🎉👨‍👩‍👧‍👦 <i><u>日本語テスト</u></i></p>
          <p><span style="background-color: #FFEB3B;"><s>한국어 &amp; 🚀</s></span></p>
         </body>
        </html>
        """
        let doc = CrossPasteFFI.parseHtmlToRichText(html: inputHtml)
        let baseFont = NSFont.systemFont(ofSize: 15)
        let defaultColor = NSColor(argb: 0xFF1F_1F1F)

        let attributed = RichTextAttributedAdapter.toAttributedString(
            document: doc,
            baseFont: baseFont,
            defaultTextColor: defaultColor
        )
        let roundTripped = RichTextAttributedAdapter.fromAttributedString(
            attributed,
            defaultTextColor: defaultColor
        )

        XCTAssertEqual(roundTripped, doc)
        XCTAssertEqual(
            CrossPasteFFI.richTextToPlainText(document: roundTripped),
            "免费核心功能：🎉👨‍👩‍👧‍👦 日本語テスト\n한국어 & 🚀"
        )
    }

    @MainActor
    func testNativeTextViewFormattingTogglesProduceCanonicalHtml() {
        let baseFont = NSFont.systemFont(ofSize: 15)
        let defaultColor = NSColor(argb: 0xFF00_0000)
        let initialDoc = CrossPasteFFI.parseHtmlToRichText(html: "<p>Hello 世界 🚀</p>")

        let textView = NSTextView(frame: NSRect(x: 0, y: 0, width: 400, height: 200))
        textView.isRichText = true
        textView.textStorage?.setAttributedString(
            RichTextAttributedAdapter.toAttributedString(
                document: initialDoc,
                baseFont: baseFont,
                defaultTextColor: defaultColor
            )
        )

        // Select "世界 🚀" (UTF-16 range: "Hello " is 6 units; "世界 🚀" is 2 + 1 + 2 = 5 units).
        textView.setSelectedRange(NSRange(location: 6, length: 5))
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.bold, in: textView, baseFont: baseFont))
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.underline, in: textView, baseFont: baseFont))
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.strikethrough, in: textView, baseFont: baseFont))

        let active = RichTextAttributedAdapter.activeFormattingState(for: textView)
        XCTAssertTrue(active.bold)
        XCTAssertFalse(active.italic)
        XCTAssertTrue(active.underline)
        XCTAssertTrue(active.strikethrough)

        let editedDoc = RichTextAttributedAdapter.fromAttributedString(
            textView.textStorage!,
            defaultTextColor: defaultColor
        )
        XCTAssertEqual(
            CrossPasteFFI.richTextToHtml(document: editedDoc),
            "<p>Hello <b><u><s>世界 🚀</s></u></b></p>"
        )

        // Toggling bold again turns it off cleanly.
        XCTAssertTrue(RichTextAttributedAdapter.toggleFormatting(.bold, in: textView, baseFont: baseFont))
        let afterUnbold = RichTextAttributedAdapter.fromAttributedString(
            textView.textStorage!,
            defaultTextColor: defaultColor
        )
        XCTAssertEqual(
            CrossPasteFFI.richTextToHtml(document: afterUnbold),
            "<p>Hello <u><s>世界 🚀</s></u></p>"
        )
    }

    @MainActor
    func testBubblePanelEscapeCallbackClosesBubbleEvenWhileLoading() {
        let localeStore = LocaleStore()
        let controller = BubbleWindowController(localeStore: localeStore)
        var closedRestoreFocus: Bool?
        controller.onClosed = { restore in
            closedRestoreFocus = restore
        }

        let searchPanel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332))
        controller.state.isLoading = true
        controller.updateAnchor(searchFrame: searchPanel.frame, itemCenterX: 400)
        controller.window.orderFrontRegardless()
        XCTAssertTrue(controller.isVisible)

        controller.window.cancelOperation(nil)
        XCTAssertFalse(controller.isVisible)
        XCTAssertEqual(closedRestoreFocus, true)
    }
}
