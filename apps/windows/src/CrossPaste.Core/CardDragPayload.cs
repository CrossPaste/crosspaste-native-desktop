using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct CardDragStorageEntry(string Path, bool IsDirectory);

/// <summary>
/// Platform-neutral payload produced when dragging a clipboard card from the Search Window to
/// external applications (matching Kotlin <c>SidePasteItemView</c> + macOS <c>CardDragProvider</c>).
/// </summary>
public sealed record CardDragPayload(
    string? Text,
    string? Html,
    string? Rtf,
    Uri? WebUri,
    string? BitmapFilePath,
    IReadOnlyList<CardDragStorageEntry> StorageEntries)
{
    public static CardDragPayload Empty { get; } = new(
        Text: null,
        Html: null,
        Rtf: null,
        WebUri: null,
        BitmapFilePath: null,
        StorageEntries: Array.Empty<CardDragStorageEntry>());

    public bool HasPayload =>
        !string.IsNullOrEmpty(Text)
        || !string.IsNullOrEmpty(Html)
        || !string.IsNullOrEmpty(Rtf)
        || WebUri is not null
        || !string.IsNullOrEmpty(BitmapFilePath)
        || StorageEntries.Count > 0;
}

/// <summary>
/// Builds a <see cref="CardDragPayload"/> for any of the 7 clipboard card types without ever
/// silently exporting a truncated preview string when full detail loading is required.
/// </summary>
public static class CardDragPayloadBuilder
{
    /// <summary>
    /// Returns <c>true</c> when the card requires an off-UI-thread <c>GetPasteDetail</c> fetch
    /// before building the drag payload.
    /// </summary>
    public static bool RequiresDetailFetch(PasteCardViewModel card) =>
        !card.IsLoading && card.Kind != PasteKind.Color;

    public static CardDragPayload Build(
        PasteCardViewModel card,
        PasteDetailViewModel? detail,
        Func<string, bool>? fileExists = null,
        Func<string, bool>? directoryExists = null)
    {
        if (card.IsLoading)
        {
            return CardDragPayload.Empty;
        }

        var checkFile = fileExists ?? File.Exists;
        var checkDir = directoryExists ?? Directory.Exists;

        switch (card.Kind)
        {
            case PasteKind.Color:
            {
                var hex = card.ColorArgb is int argb
                    ? ColorFormatting.ToHexString(argb)
                    : card.Preview;
                return string.IsNullOrEmpty(hex)
                    ? CardDragPayload.Empty
                    : CardDragPayload.Empty with { Text = hex };
            }

            case PasteKind.Text:
            case PasteKind.Unknown:
            {
                var fullText = detail?.FullText;
                return string.IsNullOrEmpty(fullText)
                    ? CardDragPayload.Empty
                    : CardDragPayload.Empty with { Text = fullText };
            }

            case PasteKind.Html:
            {
                var html = !string.IsNullOrEmpty(detail?.Html) ? detail.Html : detail?.FullText;
                var plain = detail?.FullText;
                if (string.IsNullOrEmpty(html) && string.IsNullOrEmpty(plain))
                {
                    return CardDragPayload.Empty;
                }
                return CardDragPayload.Empty with
                {
                    Html = html,
                    Text = string.IsNullOrEmpty(plain) ? null : plain,
                };
            }

            case PasteKind.Rtf:
            {
                var rtf = !string.IsNullOrEmpty(detail?.Rtf) ? detail.Rtf : null;
                var plain = detail?.FullText;
                if (string.IsNullOrEmpty(rtf) && string.IsNullOrEmpty(plain))
                {
                    return CardDragPayload.Empty;
                }
                return CardDragPayload.Empty with
                {
                    Rtf = rtf,
                    Text = string.IsNullOrEmpty(plain) ? null : plain,
                };
            }

            case PasteKind.Url:
            {
                var raw = (detail?.Url ?? card.UrlRaw ?? string.Empty).Trim();
                if (string.IsNullOrEmpty(raw))
                {
                    return CardDragPayload.Empty;
                }
                Uri? webUri = null;
                if (Uri.TryCreate(raw, UriKind.Absolute, out var parsed)
                    && (string.Equals(parsed.Scheme, Uri.UriSchemeHttp, StringComparison.OrdinalIgnoreCase)
                        || string.Equals(parsed.Scheme, Uri.UriSchemeHttps, StringComparison.OrdinalIgnoreCase)))
                {
                    webUri = parsed;
                }
                return CardDragPayload.Empty with
                {
                    Text = raw,
                    WebUri = webUri,
                };
            }

            case PasteKind.Image:
            {
                var entries = CollectExistingEntries(
                    detail?.FilePaths,
                    fallbackPaths: [card.PrimaryFilePath, card.ThumbnailPath],
                    checkFile,
                    checkDir);
                if (entries.Count == 0)
                {
                    return CardDragPayload.Empty;
                }
                var bitmapPath = entries.Count == 1 && !entries[0].IsDirectory
                    ? entries[0].Path
                    : null;
                return CardDragPayload.Empty with
                {
                    BitmapFilePath = bitmapPath,
                    StorageEntries = entries,
                };
            }

            case PasteKind.File:
            {
                var entries = CollectExistingEntries(
                    detail?.FilePaths,
                    fallbackPaths: [card.PrimaryFilePath],
                    checkFile,
                    checkDir);
                if (entries.Count == 0)
                {
                    return CardDragPayload.Empty;
                }
                return CardDragPayload.Empty with
                {
                    StorageEntries = entries,
                };
            }

            default:
                return CardDragPayload.Empty;
        }
    }

    private static List<CardDragStorageEntry> CollectExistingEntries(
        string[]? detailPaths,
        string?[] fallbackPaths,
        Func<string, bool> checkFile,
        Func<string, bool> checkDir)
    {
        var candidates = detailPaths is { Length: > 0 }
            ? detailPaths
            : fallbackPaths;

        var entries = new List<CardDragStorageEntry>();
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        foreach (var raw in candidates)
        {
            if (string.IsNullOrWhiteSpace(raw))
            {
                continue;
            }
            var trimmed = raw.Trim();
            if (!seen.Add(trimmed))
            {
                continue;
            }
            if (checkDir(trimmed))
            {
                entries.Add(new CardDragStorageEntry(trimmed, IsDirectory: true));
            }
            else if (checkFile(trimmed))
            {
                entries.Add(new CardDragStorageEntry(trimmed, IsDirectory: false));
            }
        }

        return entries;
    }
}
