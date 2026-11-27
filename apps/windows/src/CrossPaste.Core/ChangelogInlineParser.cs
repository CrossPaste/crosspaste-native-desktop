using System.Text.RegularExpressions;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Inline markdown segment parsed from a bundled changelog line (matching Kotlin
/// <c>ChangeLogContentView.kt</c> and macOS <c>ChangelogInlineParser</c>).
/// </summary>
public abstract record ChangelogInlineSegment
{
    public sealed record Text(string Value) : ChangelogInlineSegment;
    public sealed record Bold(string Value) : ChangelogInlineSegment;
    public sealed record Link(string Url, string Display) : ChangelogInlineSegment;
}

/// <summary>
/// Inline markdown parser mirroring Kotlin <c>ChangeLogContentView.kt</c>:
/// supports <c>**bold**</c> spans and bare <c>http(s)://...</c> clickable URLs.
/// </summary>
public static partial class ChangelogInlineParser
{
    private const string TrailingUrlPunctuation = ".,;:)]。，）";

    [GeneratedRegex(@"https?://\S+", RegexOptions.CultureInvariant)]
    private static partial Regex UrlRegex();

    public static IReadOnlyList<ChangelogInlineSegment> Parse(string text)
    {
        if (string.IsNullOrEmpty(text))
        {
            return Array.Empty<ChangelogInlineSegment>();
        }

        var result = new List<ChangelogInlineSegment>();
        var cursor = 0;

        while (cursor < text.Length)
        {
            var start = text.IndexOf("**", cursor, StringComparison.Ordinal);
            if (start < 0)
            {
                AppendLinkified(text[cursor..], result);
                break;
            }

            if (start > cursor)
            {
                AppendLinkified(text[cursor..start], result);
            }

            var afterStart = start + 2;
            var end = text.IndexOf("**", afterStart, StringComparison.Ordinal);
            if (end < 0)
            {
                AppendLinkified(text[start..], result);
                break;
            }

            var boldText = text[afterStart..end];
            if (boldText.Length > 0)
            {
                result.Add(new ChangelogInlineSegment.Bold(boldText));
            }

            cursor = end + 2;
        }

        return result;
    }

    private static void AppendText(string value, List<ChangelogInlineSegment> output)
    {
        if (string.IsNullOrEmpty(value))
        {
            return;
        }

        if (output.Count > 0 && output[^1] is ChangelogInlineSegment.Text prev)
        {
            output[^1] = new ChangelogInlineSegment.Text(prev.Value + value);
        }
        else
        {
            output.Add(new ChangelogInlineSegment.Text(value));
        }
    }

    private static void AppendLinkified(string text, List<ChangelogInlineSegment> output)
    {
        if (string.IsNullOrEmpty(text))
        {
            return;
        }

        var matches = UrlRegex().Matches(text);
        if (matches.Count == 0)
        {
            AppendText(text, output);
            return;
        }

        var index = 0;
        foreach (Match match in matches)
        {
            if (match.Index > index)
            {
                AppendText(text[index..match.Index], output);
            }

            var rawMatch = match.Value;
            var trimmedLen = rawMatch.Length;
            while (trimmedLen > 0 && TrailingUrlPunctuation.IndexOf(rawMatch[trimmedLen - 1]) >= 0)
            {
                trimmedLen--;
            }

            var trimmedUrl = rawMatch[..trimmedLen];
            var suffix = rawMatch[trimmedLen..];

            if (trimmedUrl.Length > 0)
            {
                output.Add(new ChangelogInlineSegment.Link(trimmedUrl, trimmedUrl));
            }

            if (suffix.Length > 0)
            {
                AppendText(suffix, output);
            }

            index = match.Index + match.Length;
        }

        if (index < text.Length)
        {
            AppendText(text[index..], output);
        }
    }
}

/// <summary>
/// Selects the primary (current-version) changelog entry and remaining historical entries,
/// matching Kotlin <c>ChangeLogContentView.kt</c>.
/// </summary>
public static class ChangelogEntrySelector
{
    public static (ChangelogEntry? Primary, IReadOnlyList<ChangelogEntry> Remaining) Select(
        IReadOnlyList<ChangelogEntry> entries,
        string currentVersion)
    {
        if (entries.Count == 0)
        {
            return (null, Array.Empty<ChangelogEntry>());
        }

        ChangelogEntry? primary = null;
        for (var i = 0; i < entries.Count; i++)
        {
            if (string.Equals(entries[i].Version, currentVersion, StringComparison.Ordinal))
            {
                primary = entries[i];
                break;
            }
        }

        primary ??= entries[0];
        var rest = new List<ChangelogEntry>(Math.Max(0, entries.Count - 1));
        foreach (var entry in entries)
        {
            if (!ReferenceEquals(entry, primary) && !Equals(entry, primary))
            {
                rest.Add(entry);
            }
        }

        return (primary, rest);
    }
}
