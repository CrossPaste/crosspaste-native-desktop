using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class SearchWindowParityTests
{
    [Fact]
    public void SourceIconCropper_SideCardRequestSize_MatchesKotlinFormula()
    {
        // trimFactor = 0.85, cropFactor = 0.76 -> product = 0.646
        // 120 / 0.646 = 185.758 -> 186
        Assert.Equal(186, SourceIconCropper.SideCardRequestSize(120));
        Assert.Equal(1, SourceIconCropper.SideCardRequestSize(0));
        Assert.Equal(1, SourceIconCropper.SideCardRequestSize(-10));
    }

    [Fact]
    public void SourceIconCropper_DetectSymmetricTrim_TrimsUniformTransparentPadding()
    {
        const int size = 100;
        var pixels = new byte[size * size * 4];
        // Opaque 80x80 inner square => 10px transparent padding on all 4 sides.
        // marginPx = round(100 * 0.025) = 3, appliedTrim = 10 - 3 = 7 (>= minTrimPx 2).
        for (var y = 10; y < 90; y++)
        {
            for (var x = 10; x < 90; x++)
            {
                var off = (y * size + x) * 4;
                pixels[off] = 200;
                pixels[off + 1] = 100;
                pixels[off + 2] = 50;
                pixels[off + 3] = 255;
            }
        }

        Assert.Equal(7, SourceIconCropper.DetectSymmetricTrim(pixels, size, size));
    }

    [Fact]
    public void SourceIconCropper_SideCardCropRect_CropsTop12Bottom12Right12Left0()
    {
        // 100x100 with trim = 0 => left=0, top=12, right=88, bottom=88 => 88x76
        var rect = SourceIconCropper.SideCardCropRect(100, 100, trim: 0);
        Assert.NotNull(rect);
        Assert.Equal(new PixelRect(0, 12, 88, 76), rect.Value);

        // With trim = 10 => trimmed 80x80 => left=10, top=10+10=20, right=90-10=80, bottom=90-10=80 => 70x60
        var trimmed = SourceIconCropper.SideCardCropRect(100, 100, trim: 10);
        Assert.NotNull(trimmed);
        Assert.Equal(new PixelRect(10, 20, 70, 60), trimmed.Value);
    }

    [Fact]
    public void SourceIconCropper_SideCardDisplaySize_FillsTitleHeightAndCapsWideIcons()
    {
        // Standard cropped icon (88x76, aspect ~1.158) fills titleHeight=60 -> width ~69.47 <= maxWidth 113.4
        var (w1, h1) = SourceIconCropper.SideCardDisplaySize(88, 76, titleHeight: 60, maxWidth: 113.4);
        Assert.Equal(60.0, h1, precision: 3);
        Assert.Equal(60.0 * (88.0 / 76.0), w1, precision: 3);

        // Panoramic icon (400x100, aspect 4.0) is capped at maxWidth=113.4 -> height scales down proportionally
        var (w2, h2) = SourceIconCropper.SideCardDisplaySize(400, 100, titleHeight: 60, maxWidth: 113.4);
        Assert.Equal(113.4, w2, precision: 3);
        Assert.Equal(113.4 * 0.25, h2, precision: 3);
    }

    [Fact]
    public void SourceIconCropper_CropPixels_CopiesExpectedSubRegion()
    {
        const int w = 4;
        const int h = 4;
        var pixels = new byte[w * h * 4];
        // Mark (2, 1) with distinct BGRA bytes
        var targetOff = (1 * w + 2) * 4;
        pixels[targetOff] = 11;
        pixels[targetOff + 1] = 22;
        pixels[targetOff + 2] = 33;
        pixels[targetOff + 3] = 255;

        var cropped = SourceIconCropper.CropPixels(pixels, w, h, new PixelRect(2, 1, 2, 2));
        Assert.Equal(2 * 2 * 4, cropped.Length);
        Assert.Equal((byte)11, cropped[0]);
        Assert.Equal((byte)22, cropped[1]);
        Assert.Equal((byte)33, cropped[2]);
        Assert.Equal((byte)255, cropped[3]);
    }

    [Fact]
    public void IconColorExtractor_ExtractsBlueDominantColorFromBgraIcon()
    {
        const int size = 32;
        var pixels = new byte[size * size * 4];
        // Solid blue (R=35, G=110, B=210, A=255) in BGRA order
        for (var i = 0; i < pixels.Length; i += 4)
        {
            pixels[i] = 210;     // B
            pixels[i + 1] = 110; // G
            pixels[i + 2] = 35;  // R
            pixels[i + 3] = 255; // A
        }

        var argb = IconColorExtractor.ExtractDominantColorArgb(pixels, size, size, isBgra: true, isPremultiplied: true);
        Assert.NotNull(argb);
        var val = argb.Value;
        Assert.Equal(0xFFu, (val >> 24) & 0xFF);
        var r = (int)((val >> 16) & 0xFF);
        var g = (int)((val >> 8) & 0xFF);
        var b = (int)(val & 0xFF);
        // Dominant channel remains blue after HSV enhancement
        Assert.True(b > g && g > r, $"Expected blue-dominant color, got RGB({r},{g},{b})");
    }

    [Fact]
    public void TypeFilterMenuPosition_OpensDirectlyBelowSearchFieldTrailingEdgeAtDefaultHeight()
    {
        var menuHeight = SearchWindowMetrics.TypeFilterMenuHeight(SearchWindowMetrics.FilterTypeChoices.Length);
        Assert.Equal(264.0, menuHeight);

        var (x, y) = SearchWindowMetrics.TypeFilterMenuPosition(
            searchLeft: 660,
            searchTop: 12,
            searchRight: 1260,
            searchBottom: 52,
            rootWidth: 1920,
            rootHeight: SearchWindowMetrics.DefaultHeight,
            menuWidth: 148,
            menuHeight: menuHeight,
            isRightToLeft: false);

        // Trailing-edge aligned: 1260 - 148 = 1112; directly below search field: 52 + 4 = 56
        Assert.Equal(1112.0, x);
        Assert.Equal(56.0, y);
        Assert.True(y + menuHeight <= SearchWindowMetrics.DefaultHeight);
    }

    [Fact]
    public void TypeFilterMenuPosition_FlipsAboveSearchFieldWhenWindowIsCompact()
    {
        var menuHeight = SearchWindowMetrics.TypeFilterMenuHeight(SearchWindowMetrics.FilterTypeChoices.Length);
        var (x, y) = SearchWindowMetrics.TypeFilterMenuPosition(
            searchLeft: 660,
            searchTop: 12,
            searchRight: 1260,
            searchBottom: 52,
            rootWidth: 1920,
            rootHeight: SearchWindowMetrics.MinHeight,
            menuWidth: 148,
            menuHeight: menuHeight,
            isRightToLeft: false);

        Assert.Equal(1112.0, x);
        // Flips above search field: 12 - 264 - 4 = -256
        Assert.Equal(-256.0, y);
    }

    [Fact]
    public void HistoryStore_OpenTypeMenu_ResetsHighlightToSelectedKindInsteadOfCancelledIndex()
    {
        var dispatcher = new ManualUiDispatcher();
        using var store = new HistoryStore(dispatcher);

        // SelectedKind is null ("All", index 0). Simulate moving highlight to Text (index 1) then cancelling.
        store.OpenTypeMenu();
        Assert.True(store.IsTypeMenuOpen);
        Assert.Equal(0, store.HighlightedTypeIndex);

        store.HighlightedTypeIndex = 1;
        store.IsTypeMenuOpen = false;

        // Re-opening must initialize highlight back to active SelectedKind (0), not cancelled 1.
        store.OpenTypeMenu();
        Assert.True(store.IsTypeMenuOpen);
        Assert.Equal(0, store.HighlightedTypeIndex);

        // After selecting Image (index 5), moving to File (index 6) and cancelling, re-opening lands on Image (5).
        var imageIndex = Array.IndexOf(SearchWindowMetrics.FilterTypeChoices, PasteKind.Image);
        Assert.True(imageIndex > 0);
        store.SetSelectedKind(PasteKind.Image);
        store.OpenTypeMenu();
        Assert.Equal(imageIndex, store.HighlightedTypeIndex);

        store.HighlightedTypeIndex = imageIndex + 1;
        store.IsTypeMenuOpen = false;
        store.OpenTypeMenu();
        Assert.Equal(imageIndex, store.HighlightedTypeIndex);
    }
}
