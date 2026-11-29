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
}
