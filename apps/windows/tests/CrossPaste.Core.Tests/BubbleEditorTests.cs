using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class BubbleEditorTests
{
    // =========================================================================
    // Bubble Window Placement (1:1 with Kotlin BubbleWindowPlacementTest.kt)
    // =========================================================================

    [Fact]
    public void BubblePositionX_CentersOnItemWhenItFits()
    {
        Assert.Equal(360.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, 500));
    }

    [Fact]
    public void BubblePositionX_ClampsToBothEdgesOfSearchWindow()
    {
        Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, 0));
        Assert.Equal(900.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, 1280));
    }

    [Fact]
    public void BubblePositionX_CentersInSearchWindowWithoutItem()
    {
        Assert.Equal(500.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, null));
    }

    [Fact]
    public void BubblePositionX_OversizedBubbleAlignsLeftForAnyItemPosition()
    {
        double?[] centers = [null, 0, 640, 1280];
        foreach (var center in centers)
        {
            Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 1320, center));
            Assert.Equal(-1280.0, BubbleWindowMetrics.BubblePositionX(-1280, 1280, 1320, center));
        }
    }

    [Fact]
    public void BubblePositionX_EqualOrZeroAvailableWidthKeepsClampRangeValid()
    {
        Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 480, 480, null));
        Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 0, 480, null));
    }

    [Fact]
    public void ComputePlacement_PositionsTailFourDipsAboveCardStripAndTracksClampedEdges()
    {
        // 1920x1080 monitor at 100% DPI: Search Window at bottom height 332 -> Y = 748.
        var searchRect = new PixelRect(0, 748, 1920, 332);
        var workArea = new PixelRect(0, 0, 1920, 1040);

        var centered = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.0, itemCenterXDip: 960, workArea);
        Assert.Equal(480, centered.WindowRect.Width);
        Assert.Equal(372, centered.WindowRect.Height);
        Assert.Equal(720, centered.WindowRect.X);
        // Card strip top = 748 + 64 = 812; tail tip = 812 - 4 = 808; bubble top = 808 - 372 = 436.
        Assert.Equal(436, centered.WindowRect.Y);
        Assert.Equal(0.5, centered.TailCenterFraction, precision: 3);

        // Left-clamped card shifts tail left (clamped to 0.1 minimum).
        var leftClamped = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.0, itemCenterXDip: 30, workArea);
        Assert.Equal(0, leftClamped.WindowRect.X);
        Assert.Equal(0.1, leftClamped.TailCenterFraction, precision: 3);

        // Right-clamped card shifts tail right (clamped to 0.9 maximum).
        var rightClamped = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.0, itemCenterXDip: 1890, workArea);
        Assert.Equal(1440, rightClamped.WindowRect.X);
        Assert.Equal(0.9, rightClamped.TailCenterFraction, precision: 3);
    }

    [Fact]
    public void ComputePlacement_ScalesWithDpiAndClampsWithinWorkArea()
    {
        // 150% DPI monitor (1920x1080 physical pixels -> 1280x720 DIP).
        var searchRect = new PixelRect(0, 582, 1920, 498);
        var workArea = new PixelRect(0, 0, 1920, 1020);

        var placement = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.5, itemCenterXDip: 640, workArea);
        Assert.Equal(720, placement.WindowRect.Width);   // 480 * 1.5
        Assert.Equal(558, placement.WindowRect.Height);  // 372 * 1.5
        Assert.Equal(600, placement.WindowRect.X);       // (960 - 360)
        // 582 - 558 - 6 + 96 = 114
        Assert.Equal(114, placement.WindowRect.Y);
        Assert.Equal(0.5, placement.TailCenterFraction, precision: 3);

        // Tail center stays inside rounded corners even for extreme fractions.
        Assert.Equal(24.0, BubbleWindowMetrics.ComputeTailCenterX(480, 12, 24, 0.0));
        Assert.Equal(456.0, BubbleWindowMetrics.ComputeTailCenterX(480, 12, 24, 1.0));
    }

    // =========================================================================
    // EditHistoryStack (1:1 with Kotlin TextEditHistoryTest.kt)
    // =========================================================================

    [Fact]
    public void EditHistoryStack_UndoRedoBoundedCapacityAndClearRedo()
    {
        var history = new EditHistoryStack<string>("v0", maxSize: 3, comparer: StringComparer.Ordinal);
        Assert.False(history.CanUndo);
        Assert.False(history.CanRedo);

        Assert.False(history.Push("v0")); // no-op duplicate
        Assert.False(history.CanUndo);

        Assert.True(history.Push("v1"));
        Assert.True(history.Push("v2"));
        Assert.True(history.Push("v3")); // evicts v0 because maxSize == 3
        Assert.Equal("v3", history.Current);

        Assert.True(history.TryUndo(out var u1));
        Assert.Equal("v2", u1);
        Assert.True(history.TryUndo(out var u2));
        Assert.Equal("v1", u2);
        Assert.False(history.TryUndo(out _));

        Assert.True(history.TryRedo(out var r1));
        Assert.Equal("v2", r1);
        Assert.True(history.CanRedo);

        history.ClearRedo();
        Assert.False(history.CanRedo);
        Assert.False(history.TryRedo(out _));

        Assert.True(history.Push("v2-branch"));
        Assert.Equal("v2-branch", history.Current);

        history.Reset("saved");
        Assert.Equal("saved", history.Current);
        Assert.False(history.CanUndo);
        Assert.False(history.CanRedo);
    }

    // =========================================================================
    // HTML Background & Ink Contrast (1:1 with PasteHtmlEditContentView.kt)
    // =========================================================================

    [Fact]
    public void HtmlEditorContrast_MatchesKotlinLogic()
    {
        var lightPalette = ThemePaletteHelper.Resolve(ThemeMode.Light, isSystemDark: false);
        var darkPalette = ThemePaletteHelper.Resolve(ThemeMode.Dark, isSystemDark: true);

        // Dark HTML background inside Light theme flips ink to light background token.
        var (darkBg, darkInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(
            unchecked((int)0xFF1E_1E1Eu),
            lightPalette);
        Assert.Equal(0xFF1E_1E1Eu, darkBg);
        Assert.Equal(lightPalette.Scheme.Background, darkInk);

        // Transparent / null background falls back to sectionCardBackground.
        var (transDarkBg, transDarkInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(0, darkPalette);
        Assert.Equal(darkPalette.Ui.SectionCardBackground, transDarkBg);
        Assert.NotEqual(darkPalette.Ui.ContentBackground, transDarkBg);
        Assert.Equal(darkPalette.Scheme.OnBackground, transDarkInk);

        var (nullLightBg, nullLightInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(null, lightPalette);
        Assert.Equal(lightPalette.Ui.SectionCardBackground, nullLightBg);
        Assert.NotEqual(lightPalette.Ui.ContentBackground, nullLightBg);
        Assert.Equal(lightPalette.Scheme.OnBackground, nullLightInk);

        Assert.Equal("a\nb\nc\n", BubbleColorAccessibility.NormalizeLineEndingsToLf("a\r\nb\rc\r"));
        Assert.Equal(string.Empty, BubbleColorAccessibility.NormalizeLineEndingsToLf(null));
    }

    // =========================================================================
    // RichTextDocument Equality, Flattening, Reconstruction & Selection Logic
    // =========================================================================

    [Fact]
    public void RichTextDocumentComparer_ComparesDeeplyByValueNotArrayReference()
    {
        var bold = RichTextDocumentHelpers.PlainStyle with { Bold = true };
        var doc1 = new RichTextDocument([new RichTextParagraph([new RichTextRun("Hello", bold)])]);
        var doc2 = new RichTextDocument([new RichTextParagraph([new RichTextRun("Hello", bold)])]);
        var doc3 = new RichTextDocument([new RichTextParagraph([new RichTextRun("World", bold)])]);

        Assert.True(RichTextDocumentComparer.Instance.Equals(doc1, doc2));
        Assert.Equal(
            RichTextDocumentComparer.Instance.GetHashCode(doc1),
            RichTextDocumentComparer.Instance.GetHashCode(doc2));
        Assert.False(RichTextDocumentComparer.Instance.Equals(doc1, doc3));

        var history = new EditHistoryStack<RichTextDocument>(doc1, comparer: RichTextDocumentComparer.Instance);
        Assert.False(history.Push(doc2)); // structurally identical document must not push duplicate entry
        Assert.True(history.Push(doc3));
        Assert.True(history.CanUndo);
    }

    [Fact]
    public void RichTextFlattenAndBuild_RoundTripsLineBreaksEmojiCjkAndStyledRuns()
    {
        var blueBold = new RichTextStyle(true, false, false, false, unchecked((int)0xFF1A73E8u), null);
        var italicUnder = new RichTextStyle(false, true, true, false, null, null);
        var yellowStrike = new RichTextStyle(false, false, false, true, null, unchecked((int)0xFFFFEB3Bu));

        var doc = new RichTextDocument(
        [
            new RichTextParagraph(
            [
                new RichTextRun("免费核心功能", blueBold),
                new RichTextRun("：🎉👨‍👩‍👧‍👦 ", RichTextDocumentHelpers.PlainStyle),
                new RichTextRun("日本語テスト", italicUnder),
            ]),
            new RichTextParagraph(Array.Empty<RichTextRun>()), // empty line (<p><br></p>)
            new RichTextParagraph(
            [
                new RichTextRun("한국어 & 🚀", yellowStrike),
                new RichTextRun(" <b>literal</b>", RichTextDocumentHelpers.PlainStyle),
            ]),
        ]);

        var flattened = RichTextDocumentHelpers.FlattenForRichEdit(doc);
        Assert.Equal("免费核心功能：🎉👨‍👩‍👧‍👦 日本語テスト\r\r한국어 & 🚀 <b>literal</b>", flattened.TextWithCr);
        Assert.Equal(5, flattened.Spans.Length);
        // Verify exact UTF-16 slice alignment across CJK and multi-codepoint emoji ZWJ sequences.
        Assert.Equal("免费核心功能", flattened.TextWithCr.Substring(flattened.Spans[0].Start, flattened.Spans[0].Length));
        Assert.Equal("：🎉👨‍👩‍👧‍👦 ", flattened.TextWithCr.Substring(flattened.Spans[1].Start, flattened.Spans[1].Length));
        Assert.Equal("日本語テスト", flattened.TextWithCr.Substring(flattened.Spans[2].Start, flattened.Spans[2].Length));
        Assert.Equal("한국어 & 🚀", flattened.TextWithCr.Substring(flattened.Spans[3].Start, flattened.Spans[3].Length));
        Assert.Equal(" <b>literal</b>", flattened.TextWithCr.Substring(flattened.Spans[4].Start, flattened.Spans[4].Length));

        // Simulate reading back from WinUI RichEditBox (including paragraph separators and trailing EOP \r).
        var segments = new List<StyledTextSegment>
        {
            new("免费核心功能", blueBold),
            new("：🎉👨‍👩‍👧‍👦 ", RichTextDocumentHelpers.PlainStyle),
            new("日本語テスト\r\r", italicUnder),
            new("한국어 & 🚀", yellowStrike),
            new(" <b>literal</b>\r", RichTextDocumentHelpers.PlainStyle),
        };

        var rebuilt = RichTextDocumentHelpers.BuildFromStyledSegments(segments, stripTrailingRichEditEop: true);
        Assert.True(RichTextDocumentComparer.Instance.Equals(doc, rebuilt));
    }

    [Fact]
    public void ComputeSelectionFormattingState_IgnoresParagraphSeparatorsAcrossMultiParagraphSelection()
    {
        var bold = RichTextDocumentHelpers.PlainStyle with { Bold = true };
        var selected = new[]
        {
            new StyledTextSegment("One", bold),
            new StyledTextSegment("\r", RichTextDocumentHelpers.PlainStyle),
            new StyledTextSegment("Two", bold),
        };

        var state = RichTextDocumentHelpers.ComputeSelectionFormattingState(
            selected,
            new RichTextFormattingState());
        Assert.True(state.Bold);
        Assert.False(RichTextDocumentHelpers.NextToggleEnabled(state, RichTextFormatToggle.Bold));

        // Selection containing only a line break falls back to caret formatting state.
        var newlineOnly = new[] { new StyledTextSegment("\r", RichTextDocumentHelpers.PlainStyle) };
        var fallback = RichTextDocumentHelpers.ComputeSelectionFormattingState(
            newlineOnly,
            new RichTextFormattingState(Bold: true, Italic: true));
        Assert.True(fallback.Bold);
        Assert.True(fallback.Italic);
    }

    [Fact]
    public void ResolveExplicitColors_StripsDefaultInkAndTransparentOrDefaultBackground()
    {
        const uint defaultInk = 0xFF1F_1F1Fu;
        const uint editorBg = 0xFFFF_FFFFu;

        var (fgDefault, bgTransparent) = RichTextDocumentHelpers.ResolveExplicitColors(
            defaultInk,
            0x0000_0000u,
            defaultInk,
            editorBg);
        Assert.Null(fgDefault);
        Assert.Null(bgTransparent);

        var (fgCustom, bgSameAsEditor) = RichTextDocumentHelpers.ResolveExplicitColors(
            0xFF1A_73E8u,
            editorBg,
            defaultInk,
            editorBg);
        Assert.Equal(unchecked((int)0xFF1A_73E8u), fgCustom);
        Assert.Null(bgSameAsEditor);

        var (_, bgHighlight) = RichTextDocumentHelpers.ResolveExplicitColors(
            defaultInk,
            0xFFFF_EB3Bu,
            defaultInk,
            editorBg);
        Assert.Equal(unchecked((int)0xFFFF_EB3Bu), bgHighlight);
    }

    // =========================================================================
    // BubbleEditorStore Concurrency & Generation Guard Regressions
    // =========================================================================

    [Fact]
    public async Task StaleSaveCompletion_DoesNotCloseOrReportOutcomeForNewerSession()
    {
        var dispatcher = new ImmediateDispatcher();
        using var store = new BubbleEditorStore(dispatcher);

        var saveStarted = new ManualResetEventSlim(false);
        var allowSaveFinish = new ManualResetEventSlim(false);
        var host = new FakeHost
        {
            OnUpdatePasteTextContent = (pasteId, _, _) =>
            {
                if (pasteId == 1)
                {
                    saveStarted.Set();
                    allowSaveFinish.Wait(TimeSpan.FromSeconds(5));
                }
                return new PasteEditOutcome.Updated();
            }
        };

        var outcomes = new List<bool>();
        store.EditOutcomeReported += outcomes.Add;

        store.Open(1, host);
        await WaitUntilAsync(() => store.Session?.PasteId == 1);

        var sessionACompleted = false;
        store.SaveText(1, "edited A", "hash-1", _ => sessionACompleted = true);
        Assert.True(saveStarted.Wait(TimeSpan.FromSeconds(2)));

        // Close session A and open session B before A's save returns.
        store.Close();
        store.Open(2, host);
        Assert.True(store.IsOpen);

        allowSaveFinish.Set();
        await WaitUntilAsync(() => store.Session?.PasteId == 2);
        await Task.Delay(50);

        Assert.False(sessionACompleted);
        Assert.Empty(outcomes);
        Assert.True(store.IsOpen);
        Assert.Equal(2, store.Session?.PasteId);
    }

    [Fact]
    public async Task ReopeningSameItemBeforeSaveCompletes_ReadsCommittedHashAndSavesWithoutConflict()
    {
        var dispatcher = new ImmediateDispatcher();
        using var store = new BubbleEditorStore(dispatcher);

        var stateLock = new object();
        var currentText = "v1";
        var currentHash = "hash-v1";
        var pausedFirstSave = false;

        var firstSaveEntered = new ManualResetEventSlim(false);
        var allowFirstSaveCommit = new ManualResetEventSlim(false);

        var host = new FakeHost
        {
            OnLoadPasteForEdit = pasteId =>
            {
                lock (stateLock)
                {
                    return new PasteEditSession(
                        PasteId: pasteId,
                        Kind: PasteKind.Text,
                        OriginalContentHash: currentHash,
                        Text: currentText,
                        RichDocument: null,
                        HtmlBackgroundArgb: null);
                }
            },
            OnUpdatePasteTextContent = (_, newText, originalHash) =>
            {
                var shouldPause = false;
                lock (stateLock)
                {
                    if (!pausedFirstSave)
                    {
                        pausedFirstSave = true;
                        shouldPause = true;
                    }
                }

                if (shouldPause)
                {
                    firstSaveEntered.Set();
                    allowFirstSaveCommit.Wait(TimeSpan.FromSeconds(5));
                }

                lock (stateLock)
                {
                    if (!string.Equals(currentHash, originalHash, StringComparison.Ordinal))
                    {
                        return new PasteEditOutcome.Conflict();
                    }
                    currentText = newText;
                    currentHash = $"hash-{newText}";
                    return new PasteEditOutcome.Updated();
                }
            }
        };

        store.Open(1, host);
        await WaitUntilAsync(() => store.Session?.OriginalContentHash == "hash-v1");
        Assert.Equal("v1", store.Session?.Text);

        // Start saving v2, then immediately close and reopen the same item before v2 commits.
        store.SaveText(1, "v2", "hash-v1", _ => { });
        Assert.True(firstSaveEntered.Wait(TimeSpan.FromSeconds(2)));

        store.Close();
        store.Open(1, host);

        // Release v2 commit; strict FIFO queue guarantees reopened load sees v2 + hash-v2.
        allowFirstSaveCommit.Set();
        await WaitUntilAsync(() => store.Session is not null);

        Assert.Equal("v2", store.Session!.Text);
        Assert.Equal("hash-v2", store.Session.OriginalContentHash);

        var secondSaveTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        store.SaveText(1, "v3", store.Session.OriginalContentHash, saved => secondSaveTcs.TrySetResult(saved));
        var secondSaved = await secondSaveTcs.Task.WaitAsync(TimeSpan.FromSeconds(2));
        Assert.True(secondSaved);
    }

    private static async Task WaitUntilAsync(Func<bool> condition, int timeoutMs = 2000)
    {
        var deadline = Environment.TickCount64 + timeoutMs;
        while (!condition())
        {
            if (Environment.TickCount64 >= deadline)
            {
                throw new TimeoutException("Condition was not satisfied within timeout.");
            }
            await Task.Delay(15);
        }
    }

    private sealed class ImmediateDispatcher : IUiDispatcher
    {
        public bool TryEnqueue(Action action)
        {
            action();
            return true;
        }
    }
}
