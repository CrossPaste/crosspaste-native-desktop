using CrossPaste.FFI;

namespace CrossPaste.Core;

public enum OpenTargetKind
{
    None,
    OpenUrl,
    OpenFileDirect,
    RevealFileInExplorer,
}

public readonly record struct ResolvedOpenTarget(OpenTargetKind Kind, string Target);

/// <summary>
/// Resolves how the "Open" action behaves for URL, file, and image cards, matching Kotlin
/// <c>DesktopUISupport.openPasteData</c>:
/// - URLs only open for <c>http</c> / <c>https</c> schemes.
/// - Previewable image and video files open directly.
/// - All other files (including executables and scripts) are revealed in Explorer instead of executed.
/// </summary>
public static class OpenTargetResolver
{
    private static readonly HashSet<string> AllowedUrlSchemes = new(StringComparer.OrdinalIgnoreCase)
    {
        Uri.UriSchemeHttp,
        Uri.UriSchemeHttps,
        Uri.UriSchemeMailto,
        Uri.UriSchemeFtp,
    };

    private static readonly HashSet<string> PreviewableImageExtensions = new(StringComparer.OrdinalIgnoreCase)
    {
        ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".ico", ".tif", ".tiff", ".heic", ".heif", ".avif",
    };

    private static readonly HashSet<string> VideoExtensions = new(StringComparer.OrdinalIgnoreCase)
    {
        ".mp4", ".mkv", ".mov", ".avi", ".wmv", ".webm", ".m4v", ".flv", ".ts", ".3gp",
    };

    public static bool IsPreviewableMediaExtension(string path)
    {
        var ext = Path.GetExtension(path);
        return !string.IsNullOrEmpty(ext)
            && (PreviewableImageExtensions.Contains(ext) || VideoExtensions.Contains(ext));
    }

    public static ResolvedOpenTarget Resolve(
        PasteCardViewModel card,
        Func<string, bool>? fileExists = null,
        Func<string, bool>? directoryExists = null)
    {
        if (card.Kind == PasteKind.Url)
        {
            var raw = (card.UrlRaw ?? card.Preview ?? string.Empty).Trim();
            if (Uri.TryCreate(raw, UriKind.Absolute, out var uri)
                && AllowedUrlSchemes.Contains(uri.Scheme))
            {
                return new ResolvedOpenTarget(OpenTargetKind.OpenUrl, uri.AbsoluteUri);
            }
            return new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
        }

        if (card.Kind is PasteKind.File or PasteKind.Image)
        {
            var path = (card.PrimaryFilePath ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
            }

            var checkFile = fileExists ?? File.Exists;
            var checkDir = directoryExists ?? Directory.Exists;

            if (checkDir(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.RevealFileInExplorer, path);
            }

            if (!checkFile(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
            }

            if (IsPreviewableMediaExtension(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.OpenFileDirect, path);
            }

            return new ResolvedOpenTarget(OpenTargetKind.RevealFileInExplorer, path);
        }

        return new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
    }
}
