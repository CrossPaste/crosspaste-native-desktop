namespace CrossPaste.Core;

public readonly record struct ArgbColor(byte A, byte R, byte G, byte B);

public static class ColorFormatting
{
    public static ArgbColor FromArgbInt32(int argb)
    {
        var value = unchecked((uint)argb);
        return new ArgbColor(
            A: (byte)((value >> 24) & 0xFF),
            R: (byte)((value >> 16) & 0xFF),
            G: (byte)((value >> 8) & 0xFF),
            B: (byte)(value & 0xFF));
    }

    public static string ToHexString(int argb)
    {
        var c = FromArgbInt32(argb);
        return c.A == 0xFF
            ? $"#{c.R:X2}{c.G:X2}{c.B:X2}"
            : $"#{c.A:X2}{c.R:X2}{c.G:X2}{c.B:X2}";
    }

    /// <summary>
    /// Formats a signed 32-bit ARGB integer (<c>0xAARRGGBB</c>) identically to Kotlin
    /// <c>PasteColor.toHexString()</c>: always 8 uppercase hex digits <c>#RRGGBBAA</c> (alpha last).
    /// </summary>
    public static string ToKotlinRgbaHexString(int argb)
    {
        var c = FromArgbInt32(argb);
        return $"#{c.R:X2}{c.G:X2}{c.B:X2}{c.A:X2}";
    }

    /// <summary>
    /// Formats a signed 32-bit ARGB integer in CSS/Kotlin CLI <c>#RRGGBB</c> (opaque) or
    /// <c>#RRGGBBAA</c> (alpha last) notation, matching macOS <c>ColorFormatting.rgbaHexString</c>.
    /// </summary>
    public static string ToRgbaHexString(int argb)
    {
        var c = FromArgbInt32(argb);
        return c.A == 0xFF
            ? $"#{c.R:X2}{c.G:X2}{c.B:X2}"
            : $"#{c.R:X2}{c.G:X2}{c.B:X2}{c.A:X2}";
    }

    /// <summary>
    /// Parses <c>#RRGGBB</c> (alpha = <c>0xFF</c>) or <c>#RRGGBBAA</c> (alpha last, matching
    /// Kotlin <c>PasteContentEditor.parseColorHex</c>) into a signed 32-bit ARGB integer.
    /// </summary>
    public static bool TryParseHexColor(string? raw, out int argb)
    {
        argb = 0;
        if (string.IsNullOrWhiteSpace(raw))
        {
            return false;
        }

        var span = raw.AsSpan().Trim();
        if (span.Length > 0 && span[0] == '#')
        {
            span = span[1..];
        }

        if (span.Length is not (6 or 8))
        {
            return false;
        }

        if (!byte.TryParse(span[0..2], System.Globalization.NumberStyles.HexNumber, System.Globalization.CultureInfo.InvariantCulture, out var r)
            || !byte.TryParse(span[2..4], System.Globalization.NumberStyles.HexNumber, System.Globalization.CultureInfo.InvariantCulture, out var g)
            || !byte.TryParse(span[4..6], System.Globalization.NumberStyles.HexNumber, System.Globalization.CultureInfo.InvariantCulture, out var b))
        {
            return false;
        }

        byte a = 0xFF;
        if (span.Length == 8
            && !byte.TryParse(span[6..8], System.Globalization.NumberStyles.HexNumber, System.Globalization.CultureInfo.InvariantCulture, out a))
        {
            return false;
        }

        var packed = ((uint)a << 24) | ((uint)r << 16) | ((uint)g << 8) | b;
        argb = unchecked((int)packed);
        return true;
    }

    public static int PackArgb(byte a, byte r, byte g, byte b) =>
        unchecked((int)(((uint)a << 24) | ((uint)r << 16) | ((uint)g << 8) | b));
}
