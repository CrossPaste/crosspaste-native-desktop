using System.Text;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class CardDisplayParityTests
{
    [Fact]
    public void KotlinColorHexString_AlwaysOutputsEightDigitUppercaseRgba()
    {
        Assert.Equal("#FF8000FF", ColorFormatting.ToKotlinRgbaHexString(unchecked((int)0xFFFF_8000)));
        Assert.Equal("#1A2B3C80", ColorFormatting.ToKotlinRgbaHexString(unchecked((int)0x801A_2B3C)));
        Assert.Equal("#00000000", ColorFormatting.ToKotlinRgbaHexString(0));
        Assert.Equal("#FFFFFFFF", ColorFormatting.ToKotlinRgbaHexString(unchecked((int)0xFFFF_FFFF)));
    }

    [Fact]
    public void CardColorAccessibility_MatchesKotlinWcagLuminanceAndThemePolarity()
    {
        Assert.Equal(0.0, CardColorAccessibility.RelativeLuminance(0xFF00_0000u), precision: 4);
        Assert.Equal(1.0, CardColorAccessibility.RelativeLuminance(0xFFFF_FFFFu), precision: 4);
        Assert.True(CardColorAccessibility.IsDarkColor(0xFF1E_1E1Eu));
        Assert.False(CardColorAccessibility.IsDarkColor(0xFFF5_F5F5u));

        Assert.Equal(CardColorAccessibility.BlackArgb, CardColorAccessibility.BestTextColorArgb(0xFFFF_FFFFu));
        Assert.Equal(CardColorAccessibility.WhiteArgb, CardColorAccessibility.BestTextColorArgb(0xFF10_1010u));

        // Mid-luminance gray (~0.45 luminance): black has > 4.5:1 contrast.
        const uint midLightGray = 0xFFB4_B4B4u;
        var lum = CardColorAccessibility.RelativeLuminance(midLightGray);
        Assert.InRange(lum, 0.4, 0.6);
        Assert.Equal(CardColorAccessibility.BlackArgb, CardColorAccessibility.BestTextColorArgb(midLightGray));

        var light = ThemePaletteHelper.CreateFallbackPalette(isDark: false);
        var dark = ThemePaletteHelper.CreateFallbackPalette(isDark: true);

        // No background or alpha == 0 falls back to theme background + onBackground.
        var lightDefault = CardColorAccessibility.ResolveRichTextColors(null, light);
        Assert.Equal(light.Scheme.Background, lightDefault.BackgroundArgb);
        Assert.Equal(light.Scheme.OnBackground, lightDefault.TextArgb);

        var transparentBg = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0x00FF_0000), dark);
        Assert.Equal(dark.Scheme.Background, transparentBg.BackgroundArgb);
        Assert.Equal(dark.Scheme.OnBackground, transparentBg.TextArgb);

        // Dark code background in light theme inverts ink to light theme's Background.
        var darkInLight = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0xFF1E_1E1E), light);
        Assert.Equal(0xFF1E_1E1Eu, darkInLight.BackgroundArgb);
        Assert.Equal(light.Scheme.Background, darkInLight.TextArgb);

        // Same dark code background in dark theme uses dark theme's OnBackground.
        var darkInDark = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0xFF1E_1E1E), dark);
        Assert.Equal(0xFF1E_1E1Eu, darkInDark.BackgroundArgb);
        Assert.Equal(dark.Scheme.OnBackground, darkInDark.TextArgb);

        // Translucent extracted background is composited opaque over theme background.
        var translucent = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0x8000_0000), light);
        Assert.Equal(0xFFu, (translucent.BackgroundArgb >> 24) & 0xFF);
        Assert.NotEqual(0xFF00_0000u, translucent.BackgroundArgb);
        Assert.NotEqual(light.Scheme.Background, translucent.BackgroundArgb);

        // BottomGradient preserves #8A8A8A8A on light/dark and boosts contrast on mid-gray (#808080).
        Assert.Equal(CardColorAccessibility.BottomGradientDefaultTextArgb,
            CardColorAccessibility.ResolveBottomGradientTextArgb(0xFFFF_FFFFu));
        Assert.Equal(CardColorAccessibility.BottomGradientDefaultTextArgb,
            CardColorAccessibility.ResolveBottomGradientTextArgb(0xFF1C_1B1Fu));
        Assert.NotEqual(CardColorAccessibility.BottomGradientDefaultTextArgb,
            CardColorAccessibility.ResolveBottomGradientTextArgb(0xFF80_8080u));
    }

    [Fact]
    public void SmartImageDisplayStrategy_MatchesKotlinThresholdsAndDecodeSizing()
    {
        var strategy = SmartImageDisplayStrategy.Default;

        // Long screenshot (> 3.0 aspect ratio AND > 2000 px height) -> FillWidth + TopCenter.
        var longShot = strategy.Compute(1080, 4000, 252, 192);
        Assert.Equal(SmartImageContentScale.FillWidth, longShot.ContentScale);
        Assert.Equal(SmartImageAlignment.TopCenter, longShot.Alignment);

        // Boundary cases fall back to Fit + Center.
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(500, 2000, 252, 192).ContentScale);
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(1000, 3000, 252, 192).ContentScale);

        // Similar aspect ratios (< 0.3 diff) -> Crop + Center.
        Assert.Equal(SmartImageContentScale.Crop, strategy.Compute(1920, 1080, 252, 192).ContentScale);
        Assert.Equal(SmartImageContentScale.Crop, strategy.Compute(512, 512, 252, 192).ContentScale);

        // Ultra-wide or regular portrait -> Fit + Center.
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(1920, 400, 252, 192).ContentScale);
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(1170, 2532, 252, 192).ContentScale);

        // Decode pixel sizing respects DPI, caps at 4096, and never upscales small images.
        Assert.Equal(683, strategy.ComputeDecodeMaxPixelSize(1920, 1080, 504, 384));
        Assert.Equal(1867, strategy.ComputeDecodeMaxPixelSize(1080, 4000, 504, 384));
        Assert.Equal(4096, strategy.ComputeDecodeMaxPixelSize(1080, 20000, 504, 384));
        Assert.Equal(64, strategy.ComputeDecodeMaxPixelSize(64, 64, 504, 384));
    }

    [Fact]
    public void ImageCardDisplayHelper_FormatsBytesLabelsBadgesAndVideoExtensionsLikeKotlin()
    {
        Assert.Equal(string.Empty, ImageCardDisplayHelper.FormatBytes(0));
        Assert.Equal(string.Empty, ImageCardDisplayHelper.FormatBytes(-5));
        Assert.Equal("500 B", ImageCardDisplayHelper.FormatBytes(500));
        Assert.Equal("1 KB", ImageCardDisplayHelper.FormatBytes(1024));
        Assert.Equal("1.5 KB", ImageCardDisplayHelper.FormatBytes(1536));
        Assert.Equal("1 MB", ImageCardDisplayHelper.FormatBytes(1024 * 1024));
        Assert.Equal("1.7 MB", ImageCardDisplayHelper.FormatBytes(1_863_330));
        Assert.Equal("1 GB", ImageCardDisplayHelper.FormatBytes(1024L * 1024 * 1024));

        Assert.Equal("PNG", ImageCardDisplayHelper.FormatLabel(".png"));
        Assert.Equal("JPEG", ImageCardDisplayHelper.FormatLabel(" jpeg "));
        Assert.Null(ImageCardDisplayHelper.FormatLabel("  "));

        Assert.Equal("1920 × 1080", ImageCardDisplayHelper.ResolutionLabel(1920, 1080));
        Assert.Null(ImageCardDisplayHelper.ResolutionLabel(0, 1080));

        Assert.Equal("2", ImageCardDisplayHelper.CountBadgeLabel(2));
        Assert.Equal("99", ImageCardDisplayHelper.CountBadgeLabel(99));
        Assert.Equal("99+", ImageCardDisplayHelper.CountBadgeLabel(100));

        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\demo.mp4"));
        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\cam.mts"));
        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\disc.vob"));
        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\clip.ogv"));
        // TypeScript .ts must NOT be classified as video.
        Assert.False(ImageCardDisplayHelper.IsVideoFile(@"C:\src\index.ts"));

        var labels = ImageCardDisplayHelper.BuildImageInfoLabels("In Downloads", ".png", 1920, 1080, 1536);
        Assert.Equal(["In Downloads", "PNG", "1920 × 1080", "1.5 KB"], labels);
    }

    [Fact]
    public void UrlMiddleEllipsisFormatter_StripsSchemeAndEllipsizesSingleAndMultiLine()
    {
        Assert.Equal("crosspaste.com/docs", UrlMiddleEllipsisFormatter.RemoveUrlScheme("https://crosspaste.com/docs"));
        Assert.Equal("example.org/a", UrlMiddleEllipsisFormatter.RemoveUrlScheme("http://example.org/a"));
        Assert.Equal("crosspaste.com/no-scheme", UrlMiddleEllipsisFormatter.RemoveUrlScheme("crosspaste.com/no-scheme"));

        // Deterministic fixed-width monospace measurer (7 epx per glyph).
        static TextLayoutMetrics FixedMeasure(string text, int maxLines, double width)
        {
            var charsPerLine = Math.Max(1, (int)Math.Floor(width / 7.0));
            var totalLines = Math.Max(1, (int)Math.Ceiling(text.Length / (double)charsPerLine));
            var overflow = totalLines > maxLines;
            var ends = new List<int>();
            for (var line = 1; line <= Math.Min(totalLines, maxLines); line++)
            {
                ends.Add(Math.Min(text.Length, line * charsPerLine));
            }
            return new TextLayoutMetrics(Math.Min(totalLines, maxLines), overflow, ends.ToArray());
        }

        var formatter = new UrlMiddleEllipsisFormatter();
        Assert.Equal("crosspaste.com/docs", formatter.Format("https://crosspaste.com/docs", 2, 236, FixedMeasure));

        var longUrl = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/134/files#diff-abcdef123456";
        var oneLine = formatter.Format(longUrl, 1, 210, FixedMeasure);
        Assert.Contains("…", oneLine);
        Assert.StartsWith("github.com/", oneLine);
        Assert.EndsWith("3456", oneLine);

        var veryLong = "https://docs.crosspaste.com/en/guides/clipboard/synchronization/architecture/deep/nested/final-endpoint.html";
        var twoLine = formatter.Format(veryLong, 2, 210, FixedMeasure);
        var oneLineSame = formatter.Format(veryLong, 1, 210, FixedMeasure);
        Assert.Contains("…", twoLine);
        Assert.StartsWith("docs.crosspaste.com/", twoLine);
        Assert.EndsWith(".html", twoLine);
        Assert.True(twoLine.Length > oneLineSame.Length);
    }

    [Fact]
    public async Task FileCardDisplayInfoAndMetadataCache_ResolveSingleFolderMultiFileAndRefreshOnRecopy()
    {
        static string InFolder(string f) => $"In {f}";

        var singleFile = FileCardDisplayInfo.Resolve(
            fileCount: 1,
            primaryFileName: "report.pdf",
            primaryFilePath: @"C:\tmp\report.pdf",
            preview: "report.pdf",
            externalFolderName: "Downloads",
            fallbackSizeBytes: 0,
            metadata: new FileCardMetadata(IsDirectory: false, FileSizeBytes: 1536),
            folderLabel: "Folder",
            inFolderFormatter: InFolder);
        Assert.Equal("report.pdf", singleFile.Title);
        Assert.Equal("In Downloads · 1.5 KB", singleFile.Subtitle);

        var singleFolder = FileCardDisplayInfo.Resolve(
            fileCount: 1,
            primaryFileName: "Projects",
            primaryFilePath: @"C:\Projects",
            preview: "Projects",
            externalFolderName: "Desktop",
            fallbackSizeBytes: 4096,
            metadata: new FileCardMetadata(IsDirectory: true, FileSizeBytes: null),
            folderLabel: "Folder",
            inFolderFormatter: InFolder);
        Assert.Equal("Projects", singleFolder.Title);
        Assert.Equal("In Desktop · Folder", singleFolder.Subtitle);

        var multiFile = FileCardDisplayInfo.Resolve(
            fileCount: 3,
            primaryFileName: "a.txt",
            primaryFilePath: @"C:\tmp\a.txt",
            preview: "a.txt, b.txt, c.txt",
            externalFolderName: "Work",
            fallbackSizeBytes: 999,
            metadata: null,
            folderLabel: "Folder",
            inFolderFormatter: InFolder);
        Assert.Null(multiFile.Title);
        Assert.Equal("In Work · a.txt, b.txt, c.txt", multiFile.Subtitle);

        // Card-scoped cache refreshes when the same path is overwritten and re-copied as a new card ID.
        var tmpDir = Path.Combine(Path.GetTempPath(), $"crosspaste-win-meta-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            var path = Path.Combine(tmpDir, "clip.mp4");
            var cache = new FileCardMetadataCache(maxEntries: 16);

            await File.WriteAllBytesAsync(path, new byte[1024]);
            var first = await cache.LoadAsync(cardId: 10, path);
            Assert.Equal(new FileCardMetadata(IsDirectory: false, FileSizeBytes: 1024), first);

            await File.WriteAllBytesAsync(path, new byte[8192]);
            var second = await cache.LoadAsync(cardId: 11, path);
            Assert.Equal(new FileCardMetadata(IsDirectory: false, FileSizeBytes: 8192), second);

            File.Delete(path);
            Directory.CreateDirectory(path);
            var third = await cache.LoadAsync(cardId: 12, path);
            Assert.Equal(new FileCardMetadata(IsDirectory: true, FileSizeBytes: null), third);
        }
        finally
        {
            try { Directory.Delete(tmpDir, recursive: true); } catch { }
        }
    }

    [Fact]
    public void RichTextPreviewHelper_ParsesLargeRtfBoundedAndGuardsBinOverflow()
    {
        // Huge/malformed \binN must never overflow or crash.
        var intMaxRtf = @"{\rtf1\ansi \bin" + int.MaxValue + " Hello}";
        _ = RichTextPreviewHelper.ParseRtfPreview(intMaxRtf);

        var hugeOverflowRtf = @"{\rtf1\ansi \bin99999999999999999999999999 Hello}";
        _ = RichTextPreviewHelper.ParseRtfPreview(hugeOverflowRtf);

        var negativeBinRtf = @"{\rtf1\ansi \bin-5 Hello}";
        _ = RichTextPreviewHelper.ParseRtfPreview(negativeBinRtf);

        // ~1.8 MiB multi-paragraph RTF parses quickly into a bounded preview keeping early styled text.
        var sb = new StringBuilder(1_900_000);
        sb.Append(@"{\rtf1\ansi{\colortbl;\red37\green99\blue235;}");
        for (var i = 0; i < 20_000; i++)
        {
            sb.Append(@"\cf1 {\b Paragraph ").Append(i).Append(@"}: styled body content for preview.\par ");
        }
        sb.Append('}');

        var doc = RichTextPreviewHelper.ParseRtfPreview(sb.ToString());
        Assert.NotNull(doc);
        Assert.True(doc!.Paragraphs.Length <= RichTextPreviewHelper.PreviewMaxLines);
        var plain = RichTextPreviewHelper.ToPlainText(doc);
        Assert.Contains("Paragraph 0", plain);
        Assert.DoesNotContain("Paragraph 19999", plain);
        Assert.True(doc.Paragraphs[0].Runs[0].Style.Bold);
        Assert.Equal(unchecked((int)0xFF25_63EB), doc.Paragraphs[0].Runs[0].Style.ForegroundArgb);
    }

    [Fact]
    public void HistoryStoreAndSyncProgressBridge_ApplyMonotonicSnapshotsAndClearOnDetach()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        var store = new HistoryStore(dispatcher);
        var progressNotifications = 0;
        store.SyncProgressChanged += () => progressNotifications++;

        store.Attach(host);
        Assert.NotNull(host.LastSyncProgressListener);
        Assert.Null(store.GetSyncProgress(101));

        // Coalesce multiple updates into latest snapshot on UI drain.
        host.LastSyncProgressListener!.OnSnapshot(new SyncProgressSnapshot(
            Revision: 1,
            Items: [new PasteSyncProgressItem(PasteId: 101, Progress: 0.25f)]));
        host.LastSyncProgressListener!.OnSnapshot(new SyncProgressSnapshot(
            Revision: 2,
            Items: [new PasteSyncProgressItem(PasteId: 101, Progress: 0.75f)]));

        dispatcher.DrainAll();
        Assert.Equal(1, progressNotifications);
        var item = store.GetSyncProgress(101);
        Assert.NotNull(item);
        Assert.Equal(0.75, SyncProgressListenerBridge.ComputeProgressFraction(item)!.Value, precision: 4);

        // NaN / out-of-range clamping matches Kotlin PasteProgressbar.
        Assert.Null(SyncProgressListenerBridge.ComputeProgressFraction(new PasteSyncProgressItem(101, float.NaN)));
        Assert.Equal(1.0, SyncProgressListenerBridge.ComputeProgressFraction(new PasteSyncProgressItem(101, 1.5f))!.Value, precision: 4);
        Assert.Equal(0.0, SyncProgressListenerBridge.ComputeProgressFraction(new PasteSyncProgressItem(101, -0.2f))!.Value, precision: 4);

        // Older out-of-order revision is ignored.
        host.LastSyncProgressListener!.OnSnapshot(new SyncProgressSnapshot(
            Revision: 1,
            Items: [new PasteSyncProgressItem(PasteId: 101, Progress: 0.1f)]));
        dispatcher.DrainAll();
        Assert.Equal(0.75f, store.GetSyncProgress(101)!.Progress);

        // Detach cancels subscription and clears active progress.
        store.Detach();
        Assert.True(host.LastSyncProgressSubscription!.Cancelled);
        Assert.Null(store.GetSyncProgress(101));
    }
}
