namespace CrossPaste.Core;

/// <summary>
/// Exact 1:1 port of Kotlin <c>AppSourceIconAlphaTrim</c>, <c>AppSourceIconCropTransformation</c>,
/// and macOS <c>SourceIconCropper</c> for clipboard card top-right source icons.
/// </summary>
public static class SourceIconCropper
{
    /// <summary>
    /// Pixels whose alpha byte is at or below this value are treated as transparent.
    /// Kept low so anti-aliased edge pixels survive the trim.
    /// </summary>
    public const byte AlphaThresholdByte = 4;

    /// <summary>
    /// Safety margin kept around the alpha bounding box so subtle shadows or glow pixels
    /// at the border of an icon are not clipped.
    /// </summary>
    public const float MarginRatio = 0.025f;

    /// <summary>
    /// Trim thinner than this ratio of the shorter side is ignored.
    /// </summary>
    public const float MinTrimRatio = 0.02f;

    /// <summary>
    /// Typical transparent padding on each side of a desktop icon, used to over-request
    /// decode resolution so the cropped bitmap remains crisp.
    /// </summary>
    public const float TypicalPaddingRatio = 0.075f;

    public const float CropTop = 0.12f;
    public const float CropBottom = 0.12f;
    public const float CropLeft = 0.0f;
    public const float CropRight = 0.12f;

    /// <summary>
    /// Over-requested decode size for <c>SideAppSourceIcon</c>
    /// (<c>AppSourceIconCropTransformation.requestSize</c>).
    /// </summary>
    public static int SideCardRequestSize(int sizePx)
    {
        if (sizePx <= 0)
        {
            return 1;
        }

        const float trimFactor = 1.0f - 2.0f * TypicalPaddingRatio;
        const float cropFactor = 1.0f - CropTop - CropBottom;
        return Math.Max((int)MathF.Round(sizePx / (trimFactor * cropFactor), MidpointRounding.AwayFromZero), 1);
    }

    /// <summary>
    /// Computes the rendered size for a side-card source icon inside <paramref name="titleHeight"/>
    /// while capping horizontal width at <paramref name="maxWidth"/> so wide/panoramic icons
    /// cannot crowd out the card title and relative time.
    /// </summary>
    public static (double Width, double Height) SideCardDisplaySize(
        double imageWidth,
        double imageHeight,
        double titleHeight,
        double maxWidth)
    {
        var clampedMaxWidth = Math.Max(maxWidth, 1.0);
        var clampedHeight = Math.Max(titleHeight, 1.0);
        if (imageWidth <= 0 || imageHeight <= 0)
        {
            return (Math.Min(clampedHeight, clampedMaxWidth), clampedHeight);
        }

        var naturalWidth = clampedHeight * (imageWidth / imageHeight);
        if (naturalWidth <= clampedMaxWidth)
        {
            return (naturalWidth, clampedHeight);
        }

        var scaledHeight = clampedMaxWidth * (imageHeight / imageWidth);
        return (clampedMaxWidth, scaledHeight);
    }

    /// <summary>
    /// Detects uniform symmetric transparent padding around an icon's opaque pixels.
    /// Accepts tightly packed 4-byte-per-pixel RGBA8888 or BGRA8888 (top-down row order,
    /// alpha at byte offset 3).
    /// </summary>
    public static int DetectSymmetricTrim(ReadOnlySpan<byte> pixels, int width, int height)
    {
        if (width <= 0 || height <= 0 || pixels.Length < width * height * 4)
        {
            return 0;
        }

        var bounds = FindContentBounds(pixels, width, height);
        if (bounds is null)
        {
            return 0;
        }

        var (left, top, right, bottom) = bounds.Value;
        var minPadding = Math.Min(
            Math.Min(left, top),
            Math.Min(width - 1 - right, height - 1 - bottom));
        return ResolveTrim(minPadding, Math.Min(width, height));
    }

    /// <summary>
    /// Computes the side-card bleed-crop rectangle after applying symmetric alpha trim:
    /// crops top 12%, bottom 12%, left 0%, right 12%.
    /// </summary>
    public static PixelRect? SideCardCropRect(int width, int height, int trim)
    {
        if (width < 4 || height < 4)
        {
            return null;
        }

        var clampedTrim = Math.Max(0, trim);
        var trimmedWidth = width - 2 * clampedTrim;
        var trimmedHeight = height - 2 * clampedTrim;
        if (trimmedWidth <= 0 || trimmedHeight <= 0)
        {
            return null;
        }

        var left = clampedTrim + (int)MathF.Round(trimmedWidth * CropLeft, MidpointRounding.AwayFromZero);
        var top = clampedTrim + (int)MathF.Round(trimmedHeight * CropTop, MidpointRounding.AwayFromZero);
        var right = clampedTrim + trimmedWidth - (int)MathF.Round(trimmedWidth * CropRight, MidpointRounding.AwayFromZero);
        var bottom = clampedTrim + trimmedHeight - (int)MathF.Round(trimmedHeight * CropBottom, MidpointRounding.AwayFromZero);

        var outWidth = Math.Max(right - left, 1);
        var outHeight = Math.Max(bottom - top, 1);
        return new PixelRect(left, top, outWidth, outHeight);
    }

    /// <summary>
    /// Extracts the sub-rectangle <paramref name="cropRect"/> from a tightly packed 4-byte-per-pixel
    /// top-down pixel buffer.
    /// </summary>
    public static byte[] CropPixels(ReadOnlySpan<byte> pixels, int width, int height, PixelRect cropRect)
    {
        var x = Math.Clamp(cropRect.X, 0, Math.Max(0, width - 1));
        var y = Math.Clamp(cropRect.Y, 0, Math.Max(0, height - 1));
        var outWidth = Math.Clamp(cropRect.Width, 1, Math.Max(1, width - x));
        var outHeight = Math.Clamp(cropRect.Height, 1, Math.Max(1, height - y));

        var srcRowStride = width * 4;
        var dstRowStride = outWidth * 4;
        var output = new byte[dstRowStride * outHeight];

        for (var row = 0; row < outHeight; row++)
        {
            var srcOffset = (y + row) * srcRowStride + x * 4;
            var dstOffset = row * dstRowStride;
            pixels.Slice(srcOffset, dstRowStride).CopyTo(output.AsSpan(dstOffset, dstRowStride));
        }

        return output;
    }

    private static (int Left, int Top, int Right, int Bottom)? FindContentBounds(
        ReadOnlySpan<byte> pixels,
        int width,
        int height)
    {
        var top = 0;
        while (top < height && IsRowTransparent(pixels, width, top))
        {
            top++;
        }

        if (top == height)
        {
            return null;
        }

        var bottom = height - 1;
        while (bottom > top && IsRowTransparent(pixels, width, bottom))
        {
            bottom--;
        }

        var left = 0;
        while (left < width && IsColumnTransparent(pixels, width, left, top, bottom))
        {
            left++;
        }

        var right = width - 1;
        while (right > left && IsColumnTransparent(pixels, width, right, top, bottom))
        {
            right--;
        }

        return (left, top, right, bottom);
    }

    private static bool IsRowTransparent(ReadOnlySpan<byte> pixels, int width, int y)
    {
        var offset = y * width * 4 + 3;
        for (var x = 0; x < width; x++)
        {
            if (pixels[offset] > AlphaThresholdByte)
            {
                return false;
            }
            offset += 4;
        }
        return true;
    }

    private static bool IsColumnTransparent(
        ReadOnlySpan<byte> pixels,
        int width,
        int x,
        int yStart,
        int yEnd)
    {
        var rowStride = width * 4;
        var offset = (yStart * width + x) * 4 + 3;
        for (var y = yStart; y <= yEnd; y++)
        {
            if (pixels[offset] > AlphaThresholdByte)
            {
                return false;
            }
            offset += rowStride;
        }
        return true;
    }

    private static int ResolveTrim(int minPadding, int shortSide)
    {
        var marginPx = (int)MathF.Round(shortSide * MarginRatio, MidpointRounding.AwayFromZero);
        var minTrimPx = Math.Max((int)MathF.Round(shortSide * MinTrimRatio, MidpointRounding.AwayFromZero), 1);
        var appliedTrim = Math.Max(minPadding - marginPx, 0);
        return appliedTrim < minTrimPx ? 0 : appliedTrim;
    }
}
