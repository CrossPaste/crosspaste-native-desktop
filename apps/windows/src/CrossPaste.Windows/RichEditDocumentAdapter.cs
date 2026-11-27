using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml.Controls;
using Windows.UI;

namespace CrossPaste.Windows;

/// <summary>
/// WebView-free bidirectional adapter between Rust's ordered-run <see cref="RichTextDocument"/>
/// and WinUI 3's native <see cref="RichEditBox"/> (<see cref="RichEditTextDocument"/> / TOM).
///
/// Writes paragraphs and UTF-16 spans sequentially without HTML WebView parsing, and reads back
/// by stepping across <see cref="TextRangeUnit.CharacterFormat"/> boundaries so CJK and surrogate
/// pair emoji runs stay exact.
/// </summary>
internal static class RichEditDocumentAdapter
{
    private static readonly Color TransparentColor = Color.FromArgb(0, 0, 0, 0);

    public static uint ColorToArgb(Color color) =>
        ((uint)color.A << 24)
        | ((uint)color.R << 16)
        | ((uint)color.G << 8)
        | color.B;

    /// <summary>
    /// Populates <paramref name="editor"/> with the ordered runs of <paramref name="document"/>
    /// and returns the effective default background ARGB reported by TOM for unhighlighted text
    /// (used to strip TOM's theme-dependent auto-background on readback).
    /// </summary>
    public static uint LoadDocument(
        RichEditBox editor,
        RichTextDocument document,
        Color defaultTextColor,
        string? fontFamilyName)
    {
        var flattened = RichTextDocumentHelpers.FlattenForRichEdit(document);
        var doc = editor.Document;

        doc.BatchDisplayUpdates();
        uint tomDefaultBackgroundArgb;
        try
        {
            doc.SetText(TextSetOptions.None, flattened.TextWithCr);

            // Reset the entire document (including the trailing EOP marker) to the default style
            // before applying explicit run formatting.
            var totalLen = flattened.TextWithCr.Length;
            var wholeRange = doc.GetRange(0, Math.Max(0, totalLen + 1));
            ApplyBaseFormat(wholeRange.CharacterFormat, defaultTextColor, fontFamilyName);

            foreach (var span in flattened.Spans)
            {
                if (span.Length <= 0)
                {
                    continue;
                }

                var range = doc.GetRange(span.Start, span.Start + span.Length);
                ApplyRunStyle(range.CharacterFormat, span.Style, defaultTextColor, fontFamilyName);
            }

            // Probe the trailing EOP's background color (always unhighlighted) so ReadDocument
            // recognizes TOM's auto-background sentinel across Light/Dark and Windows versions.
            var eopRange = doc.GetRange(totalLen, totalLen + 1);
            tomDefaultBackgroundArgb = ColorToArgb(eopRange.CharacterFormat.BackgroundColor);

            // Reset caret to document start with clean typing attributes.
            doc.Selection.SetRange(0, 0);
            if (flattened.Spans.Length > 0 && flattened.Spans[0].Start == 0)
            {
                ApplyRunStyle(doc.Selection.CharacterFormat, flattened.Spans[0].Style, defaultTextColor, fontFamilyName);
            }
            else
            {
                ApplyBaseFormat(doc.Selection.CharacterFormat, defaultTextColor, fontFamilyName);
            }
        }
        finally
        {
            doc.ApplyDisplayUpdates();
        }

        return tomDefaultBackgroundArgb;
    }

    /// <summary>
    /// Reads the current content and inline formatting of <paramref name="editor"/> back into a
    /// normalized <see cref="RichTextDocument"/>.
    /// </summary>
    public static RichTextDocument ReadDocument(
        RichEditBox editor,
        uint defaultForegroundArgb,
        uint editorBackgroundArgb,
        uint tomDefaultBackgroundArgb = 0)
    {
        var doc = editor.Document;
        doc.GetText(TextGetOptions.None, out var fullText);
        if (string.IsNullOrEmpty(fullText))
        {
            return RichTextDocumentHelpers.EmptyDocument();
        }

        var segments = EnumerateStyledSegments(
            doc,
            fullText,
            rangeStart: 0,
            rangeEnd: fullText.Length,
            defaultForegroundArgb: defaultForegroundArgb,
            editorBackgroundArgb: editorBackgroundArgb,
            tomDefaultBackgroundArgb: tomDefaultBackgroundArgb);

        return RichTextDocumentHelpers.BuildFromStyledSegments(segments, stripTrailingRichEditEop: true);
    }

    /// <summary>
    /// Inspects the active inline formatting flags at the current selection (skipping pure
    /// paragraph separators) or caret typing attributes when the selection is empty.
    /// </summary>
    public static RichTextFormattingState GetActiveFormattingState(RichEditBox editor)
    {
        var doc = editor.Document;
        var selection = doc.Selection;
        var start = Math.Min(selection.StartPosition, selection.EndPosition);
        var end = Math.Max(selection.StartPosition, selection.EndPosition);

        var caretState = ReadFormattingState(selection.CharacterFormat);
        if (start == end)
        {
            return caretState;
        }

        doc.GetText(TextGetOptions.None, out var fullText);
        if (string.IsNullOrEmpty(fullText))
        {
            return caretState;
        }

        var clampedStart = Math.Clamp(start, 0, fullText.Length);
        var clampedEnd = Math.Clamp(end, clampedStart, fullText.Length);
        if (clampedStart == clampedEnd)
        {
            return caretState;
        }

        var segments = EnumerateStyledSegments(
            doc,
            fullText,
            clampedStart,
            clampedEnd,
            defaultForegroundArgb: 0,
            editorBackgroundArgb: 0,
            tomDefaultBackgroundArgb: 0);

        return RichTextDocumentHelpers.ComputeSelectionFormattingState(segments, caretState);
    }

    /// <summary>
    /// Toggles bold, italic, underline, or strikethrough on the active selection (or caret typing
    /// attributes when empty). Returns <c>true</c> if backing document content formatting changed.
    /// </summary>
    public static bool ToggleFormatting(RichEditBox editor, RichTextFormatToggle toggle)
    {
        var current = GetActiveFormattingState(editor);
        var enable = RichTextDocumentHelpers.NextToggleEnabled(current, toggle);

        var doc = editor.Document;
        var selection = doc.Selection;
        var start = Math.Min(selection.StartPosition, selection.EndPosition);
        var end = Math.Max(selection.StartPosition, selection.EndPosition);

        if (start == end)
        {
            ApplyToggleToFormat(selection.CharacterFormat, toggle, enable);
            return false;
        }

        doc.BatchDisplayUpdates();
        try
        {
            var range = doc.GetRange(start, end);
            ApplyToggleToFormat(range.CharacterFormat, toggle, enable);
            ApplyToggleToFormat(selection.CharacterFormat, toggle, enable);
        }
        finally
        {
            doc.ApplyDisplayUpdates();
        }

        return true;
    }

    private static List<StyledTextSegment> EnumerateStyledSegments(
        RichEditTextDocument doc,
        string fullText,
        int rangeStart,
        int rangeEnd,
        uint defaultForegroundArgb,
        uint editorBackgroundArgb,
        uint tomDefaultBackgroundArgb)
    {
        var segments = new List<StyledTextSegment>();
        var pos = rangeStart;

        while (pos < rangeEnd)
        {
            var probe = doc.GetRange(pos, pos);
            var moved = probe.MoveEnd(TextRangeUnit.CharacterFormat, 1);
            var nextEnd = moved > 0 && probe.EndPosition > pos
                ? Math.Min(probe.EndPosition, rangeEnd)
                : Math.Min(pos + 1, rangeEnd);

            if (nextEnd <= pos)
            {
                break;
            }

            // Ensure the range ends at `nextEnd` when clamped to `rangeEnd`.
            if (probe.EndPosition != nextEnd)
            {
                probe.EndPosition = nextEnd;
            }

            var text = fullText.Substring(pos, nextEnd - pos);
            var style = ExtractStyle(
                probe.CharacterFormat,
                defaultForegroundArgb,
                editorBackgroundArgb,
                tomDefaultBackgroundArgb);
            segments.Add(new StyledTextSegment(text, style));
            pos = nextEnd;
        }

        return segments;
    }

    private static void ApplyBaseFormat(
        ITextCharacterFormat format,
        Color defaultTextColor,
        string? fontFamilyName)
    {
        format.Bold = FormatEffect.Off;
        format.Italic = FormatEffect.Off;
        format.Underline = UnderlineType.None;
        format.Strikethrough = FormatEffect.Off;
        format.ForegroundColor = defaultTextColor;
        format.BackgroundColor = TransparentColor;
        if (!string.IsNullOrWhiteSpace(fontFamilyName))
        {
            format.Name = fontFamilyName;
        }
    }

    private static void ApplyRunStyle(
        ITextCharacterFormat format,
        RichTextStyle style,
        Color defaultTextColor,
        string? fontFamilyName)
    {
        format.Bold = style.Bold ? FormatEffect.On : FormatEffect.Off;
        format.Italic = style.Italic ? FormatEffect.On : FormatEffect.Off;
        format.Underline = style.Underline ? UnderlineType.Single : UnderlineType.None;
        format.Strikethrough = style.Strikethrough ? FormatEffect.On : FormatEffect.Off;
        format.ForegroundColor = style.ForegroundArgb is int fg
            ? ThemeBrushHelper.ColorFromArgb(fg)
            : defaultTextColor;
        format.BackgroundColor = style.BackgroundArgb is int bg
            ? ThemeBrushHelper.ColorFromArgb(bg)
            : TransparentColor;
        if (!string.IsNullOrWhiteSpace(fontFamilyName))
        {
            format.Name = fontFamilyName;
        }
    }

    private static RichTextFormattingState ReadFormattingState(ITextCharacterFormat format) => new(
        Bold: format.Bold == FormatEffect.On,
        Italic: format.Italic == FormatEffect.On,
        Underline: format.Underline != UnderlineType.None && format.Underline != UnderlineType.Undefined,
        Strikethrough: format.Strikethrough == FormatEffect.On);

    private static RichTextStyle ExtractStyle(
        ITextCharacterFormat format,
        uint defaultForegroundArgb,
        uint editorBackgroundArgb,
        uint tomDefaultBackgroundArgb)
    {
        var flags = ReadFormattingState(format);
        var rawFg = ColorToArgb(format.ForegroundColor);
        var rawBg = ColorToArgb(format.BackgroundColor);
        if (tomDefaultBackgroundArgb != 0 && rawBg == tomDefaultBackgroundArgb)
        {
            rawBg = 0;
        }

        var (fg, bg) = RichTextDocumentHelpers.ResolveExplicitColors(
            rawFg,
            rawBg,
            defaultForegroundArgb,
            editorBackgroundArgb);

        return new RichTextStyle(
            Bold: flags.Bold,
            Italic: flags.Italic,
            Underline: flags.Underline,
            Strikethrough: flags.Strikethrough,
            ForegroundArgb: fg,
            BackgroundArgb: bg);
    }

    private static void ApplyToggleToFormat(
        ITextCharacterFormat format,
        RichTextFormatToggle toggle,
        bool enabled)
    {
        switch (toggle)
        {
            case RichTextFormatToggle.Bold:
                format.Bold = enabled ? FormatEffect.On : FormatEffect.Off;
                break;
            case RichTextFormatToggle.Italic:
                format.Italic = enabled ? FormatEffect.On : FormatEffect.Off;
                break;
            case RichTextFormatToggle.Underline:
                format.Underline = enabled ? UnderlineType.Single : UnderlineType.None;
                break;
            case RichTextFormatToggle.Strikethrough:
                format.Strikethrough = enabled ? FormatEffect.On : FormatEffect.Off;
                break;
        }
    }
}
