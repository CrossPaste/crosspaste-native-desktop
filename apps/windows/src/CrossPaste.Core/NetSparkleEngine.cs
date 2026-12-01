using System.ComponentModel;
using System.Net;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Text;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.AppCastHandlers;
using NetSparkleUpdater.Configurations;
using NetSparkleUpdater.Enums;
using NetSparkleUpdater.Events;
using NetSparkleUpdater.Interfaces;
using NetSparkleUpdater.SignatureVerifiers;

namespace CrossPaste.Core;

/// <summary>
/// Active Windows distribution / update channel.
/// </summary>
public enum WindowsUpdateChannel
{
    /// <summary>Unpackaged desktop build with a configured Ed25519 key managed by NetSparkleUpdater.</summary>
    Sparkle,
    /// <summary>Microsoft Store (MSIX) packaged app — updates are managed by the Store.</summary>
    Store,
    /// <summary>Unpackaged development build without an Ed25519 key — metadata check + browser download.</summary>
    ManualFallback,
}

/// <summary>
/// Headless in-app download/install progress phase for <see cref="UpdateCheckStore"/>.
/// </summary>
public enum UpdateInstallPhase
{
    Idle,
    Checking,
    Available,
    Downloading,
    Verifying,
    ReadyToInstall,
    Installing,
    Failed,
}

/// <summary>
/// Signed update item discovered from a Sparkle appcast feed.
/// </summary>
public sealed record SparkleUpdateCandidate(
    string Version,
    string Tag,
    string DownloadUrl,
    string ReleaseUrl,
    string Signature,
    AppCastItem? RawItem = null);

public sealed record SparkleCheckOutcome(
    bool Succeeded,
    bool HasUpdate,
    SparkleUpdateCandidate? Candidate);

public sealed record SparkleDownloadOutcome(
    bool Succeeded,
    bool Canceled,
    bool SignatureInvalid,
    string? DownloadedFilePath,
    string? ErrorMessage);

/// <summary>
/// Abstraction over <see cref="NetSparkleUpdater.SparkleUpdater"/> so <see cref="UpdateCheckStore"/>
/// can be deterministically tested without hitting real installers or Windows APIs.
/// </summary>
public interface INetSparkleUpdateDriver : IDisposable
{
    WindowsUpdateChannel Channel { get; }
    bool IsSparkleActive { get; }

    Task<SparkleCheckOutcome> CheckForUpdatesAsync(
        SettingsSnapshot settings,
        string appcastUrl,
        string releasesFallbackUrl,
        CancellationToken cancellationToken);

    Task<SparkleDownloadOutcome> DownloadUpdateAsync(
        SettingsSnapshot settings,
        SparkleUpdateCandidate candidate,
        Action<int>? onProgressPercent,
        CancellationToken cancellationToken);

    Task<bool> InstallUpdateAsync(
        SparkleUpdateCandidate candidate,
        string downloadedFilePath,
        Func<Task> closeApplicationAsync,
        CancellationToken cancellationToken);

    void CancelDownload();
}

/// <summary>
/// Detects whether the current process is running with an MSIX / Microsoft Store package identity.
/// </summary>
public static class WindowsPackageIdentityDetector
{
    private const int ErrorSuccess = 0;
    private const int ErrorInsufficientBuffer = 122;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetCurrentPackageFullName(ref uint packageFullNameLength, char[]? packageFullName);

    public static bool IsPackagedStoreApp()
    {
        if (!OperatingSystem.IsWindows())
        {
            return false;
        }

        try
        {
            uint length = 0;
            var result = GetCurrentPackageFullName(ref length, null);
            return result == ErrorInsufficientBuffer || (result == ErrorSuccess && length > 0);
        }
        catch
        {
            return false;
        }
    }
}

/// <summary>
/// Ed25519 signature verifier compatible with Sparkle 2 <c>appcast.xml</c> feeds:
/// - Does NOT require a separate <c>appcast.xml.signature</c> sidecar (<see cref="SecurityMode.OnlyVerifySoftwareDownloads"/>).
/// - Strictly requires a valid 32-byte Ed25519 public key AND a valid Ed25519 signature for every
///   downloaded binary, returning <see cref="ValidationResult.Invalid"/> (never <see cref="ValidationResult.Unchecked"/>)
///   when either is missing or malformed.
/// </summary>
public sealed class StrictEd25519SoftwareDownloadVerifier : ISignatureVerifier
{
    private readonly Ed25519Checker? _inner;
    private readonly bool _hasValidKey;

    public StrictEd25519SoftwareDownloadVerifier(string? base64PublicKey)
    {
        var trimmed = base64PublicKey?.Trim();
        if (IsValidBase64Ed25519PublicKey(trimmed))
        {
            var checker = new Ed25519Checker(
                SecurityMode.Strict,
                publicKey: trimmed,
                publicKeyFile: null,
                readFileBeingVerifiedInChunks: true);
            if (checker.HasValidKeyInformation())
            {
                _inner = checker;
                _hasValidKey = true;
            }
        }
    }

    public static bool IsValidBase64Ed25519PublicKey(string? base64Key)
    {
        if (string.IsNullOrWhiteSpace(base64Key))
        {
            return false;
        }

        try
        {
            var bytes = Convert.FromBase64String(base64Key.Trim());
            return bytes.Length == 32;
        }
        catch (FormatException)
        {
            return false;
        }
    }

    public SecurityMode SecurityMode
    {
        get => SecurityMode.OnlyVerifySoftwareDownloads;
        set { /* intentionally fixed so appcast XML parses without sidecar while binary verification stays strict */ }
    }

    public bool HasValidKeyInformation() => _hasValidKey && _inner is not null;

    public ValidationResult VerifySignature(string signature, byte[] dataToVerify)
    {
        if (!HasValidKeyInformation() || string.IsNullOrWhiteSpace(signature) || dataToVerify is null)
        {
            return ValidationResult.Invalid;
        }

        try
        {
            var result = _inner!.VerifySignature(signature.Trim(), dataToVerify);
            return result == ValidationResult.Valid ? ValidationResult.Valid : ValidationResult.Invalid;
        }
        catch
        {
            return ValidationResult.Invalid;
        }
    }

    public ValidationResult VerifySignatureOfFile(string signature, string binaryPath)
    {
        if (!HasValidKeyInformation() || string.IsNullOrWhiteSpace(signature) || string.IsNullOrWhiteSpace(binaryPath))
        {
            return ValidationResult.Invalid;
        }

        if (!File.Exists(binaryPath))
        {
            return ValidationResult.Invalid;
        }

        try
        {
            var result = _inner!.VerifySignatureOfFile(signature.Trim(), binaryPath);
            return result == ValidationResult.Valid ? ValidationResult.Valid : ValidationResult.Invalid;
        }
        catch
        {
            return ValidationResult.Invalid;
        }
    }

    public ValidationResult VerifySignatureOfString(string signature, string data)
    {
        if (data is null)
        {
            return ValidationResult.Invalid;
        }

        return VerifySignature(signature, Encoding.UTF8.GetBytes(data));
    }
}

/// <summary>
/// Filters Sparkle appcast items for Windows, matching CPU architecture (x64 vs ARM64),
/// enforcing strict SemVer comparison against the running CrossPaste version, and rejecting
/// unsigned items when signature verification is required.
/// </summary>
public sealed class CrossPasteWindowsAppCastFilter : IAppCastFilter
{
    private readonly Architecture _targetArch;
    private readonly bool _requireSignature;

    public CrossPasteWindowsAppCastFilter(
        Architecture? targetArch = null,
        bool requireSignature = true)
    {
        _targetArch = targetArch ?? RuntimeInformation.ProcessArchitecture;
        _requireSignature = requireSignature;
    }

    public IEnumerable<AppCastItem> GetFilteredAppCastItems(SemVerLike installed, IEnumerable<AppCastItem> items)
    {
        var matches = new List<AppCastItem>();
        foreach (var item in items)
        {
            if (item is null)
            {
                continue;
            }

            if (!MatchesWindowsArchitecture(item, _targetArch))
            {
                continue;
            }

            if (string.IsNullOrWhiteSpace(item.DownloadLink)
                || !Uri.TryCreate(item.DownloadLink, UriKind.Absolute, out var downloadUri)
                || (downloadUri.Scheme != Uri.UriSchemeHttps && downloadUri.Scheme != Uri.UriSchemeHttp))
            {
                continue;
            }

            if (_requireSignature && string.IsNullOrWhiteSpace(item.DownloadSignature))
            {
                continue;
            }

            var candidateVersion = string.IsNullOrWhiteSpace(item.ShortVersion)
                ? item.Version
                : item.ShortVersion;
            if (string.IsNullOrWhiteSpace(candidateVersion))
            {
                continue;
            }

            if (SemVerLike.Parse(candidateVersion).CompareTo(installed) <= 0)
            {
                continue;
            }

            matches.Add(item);
        }

        // Order descending by version so index 0 is always the newest compatible release.
        matches.Sort((a, b) =>
        {
            var va = SemVerLike.Parse(string.IsNullOrWhiteSpace(a.ShortVersion) ? a.Version : a.ShortVersion);
            var vb = SemVerLike.Parse(string.IsNullOrWhiteSpace(b.ShortVersion) ? b.Version : b.ShortVersion);
            return vb.CompareTo(va);
        });

        return matches;
    }

    public static bool MatchesWindowsArchitecture(AppCastItem item, Architecture targetArch)
    {
        var os = (item.OperatingSystem ?? string.Empty).Trim().ToLowerInvariant();
        if (!string.IsNullOrEmpty(os) && !os.Contains("win", StringComparison.Ordinal))
        {
            return false;
        }

        var hint = $"{os} {item.DownloadLink ?? string.Empty}".ToLowerInvariant();
        var mentionsArm64 = hint.Contains("arm64", StringComparison.Ordinal)
            || hint.Contains("aarch64", StringComparison.Ordinal);
        var mentionsX64 = hint.Contains("x64", StringComparison.Ordinal)
            || hint.Contains("amd64", StringComparison.Ordinal)
            || hint.Contains("x86_64", StringComparison.Ordinal)
            || hint.Contains("win64", StringComparison.Ordinal);

        if (mentionsArm64 && !mentionsX64)
        {
            return targetArch == Architecture.Arm64;
        }

        if (mentionsX64 && !mentionsArm64)
        {
            return targetArch == Architecture.X64;
        }

        // Architecture-neutral Windows entry (e.g. sparkle:os="windows") matches any Windows arch.
        return true;
    }
}

/// <summary>
/// Minimal NativeAOT-safe assembly accessor providing app identity and version without reflection.
/// </summary>
internal sealed class StaticAssemblyAccessor : IAssemblyAccessor
{
    public StaticAssemblyAccessor(string version)
    {
        AssemblyVersion = string.IsNullOrWhiteSpace(version) ? "3.0.0" : version.Trim();
    }

    public string AssemblyCompany => "CrossPaste";
    public string AssemblyCopyright => "Copyright CrossPaste";
    public string AssemblyDescription => "CrossPaste";
    public string AssemblyTitle => "CrossPaste";
    public string AssemblyProduct => "CrossPaste";
    public string AssemblyVersion { get; }
}

/// <summary>
/// In-memory NetSparkle configuration that avoids registry/filesystem side effects and
/// keeps version resolution synchronized with Rust <see cref="SettingsSnapshot.AppVersion"/>.
/// </summary>
internal sealed class InMemorySparkleConfiguration : Configuration
{
    public InMemorySparkleConfiguration(string currentVersion)
        : base(new StaticAssemblyAccessor(currentVersion))
    {
        CheckForUpdate = true;
    }

    public override void Reload()
    {
        CheckForUpdate = true;
    }

    public override void SetVersionToSkip(string version)
    {
        LastVersionSkipped = version;
    }

    public override void TouchCheckTime()
    {
        LastCheckTime = DateTime.UtcNow;
    }

    public override void TouchProfileTime()
    {
        LastConfigUpdate = DateTime.UtcNow;
    }
}

/// <summary>
/// Proxy-aware <see cref="IAppCastDataDownloader"/> honoring CrossPaste's manual HTTP/SOCKS5 proxy settings.
/// </summary>
internal sealed class CrossPasteAppCastDataDownloader : IAppCastDataDownloader
{
    private const int MaxAppCastBytes = 1024 * 1024;
    private readonly SettingsSnapshot _settings;
    private readonly TimeSpan _timeout;
    private readonly CancellationToken _cancellationToken;

    public CrossPasteAppCastDataDownloader(
        SettingsSnapshot settings,
        TimeSpan timeout,
        CancellationToken cancellationToken)
    {
        _settings = settings;
        _timeout = timeout;
        _cancellationToken = cancellationToken;
    }

    public string DownloadAndGetAppCastData(string url) =>
        DownloadAndGetAppCastDataAsync(url).GetAwaiter().GetResult();

    public async Task<string> DownloadAndGetAppCastDataAsync(string url)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri))
        {
            return string.Empty;
        }

        var proxyResolution = UpdateCheckStore.ResolveManualProxy(_settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            return string.Empty;
        }

        using var cts = CancellationTokenSource.CreateLinkedTokenSource(_cancellationToken);
        cts.CancelAfter(_timeout);

        using var handler = CreateHttpHandler(proxyResolution, _timeout);
        using var client = new HttpClient(handler, disposeHandler: false)
        {
            Timeout = Timeout.InfiniteTimeSpan,
        };
        client.DefaultRequestHeaders.CacheControl = new CacheControlHeaderValue
        {
            NoCache = true,
            NoStore = true,
        };

        try
        {
            using var response = await client.GetAsync(
                uri,
                HttpCompletionOption.ResponseHeadersRead,
                cts.Token).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode)
            {
                return string.Empty;
            }

            if (response.Content.Headers.ContentLength is long contentLength && contentLength > MaxAppCastBytes)
            {
                return string.Empty;
            }

            await using var stream = await response.Content.ReadAsStreamAsync(cts.Token).ConfigureAwait(false);
            using var memory = new MemoryStream();
            var buffer = new byte[4096];
            int read;
            while ((read = await stream.ReadAsync(buffer, cts.Token).ConfigureAwait(false)) > 0)
            {
                if (memory.Length + read > MaxAppCastBytes)
                {
                    return string.Empty;
                }
                memory.Write(buffer, 0, read);
            }

            return Encoding.UTF8.GetString(memory.ToArray());
        }
        catch
        {
            return string.Empty;
        }
    }

    public Encoding GetAppCastEncoding() => Encoding.UTF8;

    internal static SocketsHttpHandler CreateHttpHandler(
        ManualProxyResolution proxyResolution,
        TimeSpan connectTimeoutCap)
    {
        var connectTimeout = connectTimeoutCap < TimeSpan.FromSeconds(15)
            ? connectTimeoutCap
            : TimeSpan.FromSeconds(15);

        var handler = new SocketsHttpHandler
        {
            ConnectTimeout = connectTimeout,
            AllowAutoRedirect = true,
            AutomaticDecompression = DecompressionMethods.GZip | DecompressionMethods.Deflate,
        };

        if (proxyResolution.Status == ManualProxyResolutionStatus.Valid
            && proxyResolution.ProxyUri is Uri proxyUri)
        {
            handler.UseProxy = true;
            handler.Proxy = new WebProxy(proxyUri);
        }

        return handler;
    }
}

/// <summary>
/// Proxy-aware streaming <see cref="IUpdateDownloader"/> for NetSparkleUpdater installer downloads.
/// </summary>
internal sealed class CrossPasteUpdateFileDownloader : IUpdateDownloader, IDisposable
{
    private readonly SettingsSnapshot _settings;
    private readonly TimeSpan _timeout;
    private CancellationTokenSource? _activeCts;
    private volatile bool _isDownloading;

    public CrossPasteUpdateFileDownloader(SettingsSnapshot settings, TimeSpan? timeout = null)
    {
        _settings = settings;
        _timeout = timeout ?? TimeSpan.FromMinutes(15);
    }

    public bool IsDownloading => _isDownloading;

    public event DownloadFromPathToPathEvent? DownloadStarted;
    public event DownloadProgressEvent? DownloadProgressChanged;
    public event AsyncCompletedEventHandler? DownloadFileCompleted;

    public async Task DownloadFile(Uri? uri, string downloadFilePath)
    {
        if (uri is null || string.IsNullOrWhiteSpace(downloadFilePath))
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                new ArgumentException("Invalid download URL or target path."),
                cancelled: false,
                userState: null));
            return;
        }

        var proxyResolution = UpdateCheckStore.ResolveManualProxy(_settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                new InvalidOperationException("Invalid manual proxy configuration."),
                cancelled: false,
                userState: null));
            return;
        }

        CancelDownload();
        var cts = new CancellationTokenSource(_timeout);
        _activeCts = cts;
        _isDownloading = true;

        try
        {
            var directory = Path.GetDirectoryName(downloadFilePath);
            if (!string.IsNullOrEmpty(directory))
            {
                Directory.CreateDirectory(directory);
            }

            DownloadStarted?.Invoke(this, uri.ToString(), downloadFilePath);

            using var handler = CrossPasteAppCastDataDownloader.CreateHttpHandler(proxyResolution, TimeSpan.FromSeconds(15));
            using var client = new HttpClient(handler, disposeHandler: false)
            {
                Timeout = Timeout.InfiniteTimeSpan,
            };

            using var response = await client.GetAsync(
                uri,
                HttpCompletionOption.ResponseHeadersRead,
                cts.Token).ConfigureAwait(false);
            response.EnsureSuccessStatusCode();

            var totalBytes = response.Content.Headers.ContentLength ?? -1L;
            long receivedBytes = 0;
            var lastReportedPercent = -1;

            await using (var remoteStream = await response.Content.ReadAsStreamAsync(cts.Token).ConfigureAwait(false))
            await using (var fileStream = new FileStream(
                downloadFilePath,
                FileMode.Create,
                FileAccess.Write,
                FileShare.None,
                bufferSize: 81920,
                useAsync: true))
            {
                var buffer = new byte[81920];
                int bytesRead;
                while ((bytesRead = await remoteStream.ReadAsync(buffer, cts.Token).ConfigureAwait(false)) > 0)
                {
                    await fileStream.WriteAsync(buffer.AsMemory(0, bytesRead), cts.Token).ConfigureAwait(false);
                    receivedBytes += bytesRead;

                    var percent = totalBytes > 0
                        ? (int)Math.Clamp((receivedBytes * 100L) / totalBytes, 0, 100)
                        : 0;
                    if (percent != lastReportedPercent)
                    {
                        lastReportedPercent = percent;
                        DownloadProgressChanged?.Invoke(
                            this,
                            new ItemDownloadProgressEventArgs(percent, null, receivedBytes, totalBytes));
                    }
                }
            }

            _isDownloading = false;
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: false, userState: null));
        }
        catch (OperationCanceledException)
        {
            _isDownloading = false;
            TryDeleteFile(downloadFilePath);
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: true, userState: null));
        }
        catch (Exception ex)
        {
            _isDownloading = false;
            TryDeleteFile(downloadFilePath);
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(ex, cancelled: false, userState: null));
        }
        finally
        {
            if (ReferenceEquals(_activeCts, cts))
            {
                _activeCts = null;
            }
            cts.Dispose();
        }
    }

    public void CancelDownload()
    {
        try
        {
            _activeCts?.Cancel();
        }
        catch
        {
            // Ignore disposal races.
        }
    }

    public Task<string?> RetrieveDestinationFileNameAsync(AppCastItem item)
    {
        if (string.IsNullOrWhiteSpace(item.DownloadLink)
            || !Uri.TryCreate(item.DownloadLink, UriKind.Absolute, out var uri))
        {
            return Task.FromResult<string?>(null);
        }

        var rawName = Path.GetFileName(uri.LocalPath);
        if (string.IsNullOrWhiteSpace(rawName))
        {
            return Task.FromResult<string?>(null);
        }

        foreach (var invalid in Path.GetInvalidFileNameChars())
        {
            rawName = rawName.Replace(invalid, '_');
        }

        return Task.FromResult<string?>(rawName);
    }

    public void Dispose()
    {
        CancelDownload();
        _activeCts?.Dispose();
        _activeCts = null;
    }

    private static void TryDeleteFile(string path)
    {
        try
        {
            if (File.Exists(path))
            {
                File.Delete(path);
            }
        }
        catch
        {
            // Best-effort cleanup.
        }
    }
}

/// <summary>
/// Production <see cref="INetSparkleUpdateDriver"/> powered by <see cref="NetSparkleUpdater.SparkleUpdater"/> 3.x.
/// </summary>
public sealed class NetSparkleUpdateDriver : INetSparkleUpdateDriver
{
    private readonly string? _publicEd25519Key;
    private readonly string? _appcastUrlOverride;
    private readonly Architecture _targetArchitecture;
    private readonly string _downloadDirectory;
    private readonly TimeSpan _checkTimeout;
    private readonly object _downloadGate = new();
    private SparkleUpdater? _activeDownloadUpdater;
    private CancellationTokenSource? _activeDownloadCts;

    public NetSparkleUpdateDriver(
        bool? isPackagedStoreAppOverride = null,
        string? publicEd25519KeyOverride = null,
        string? appcastUrlOverride = null,
        Architecture? targetArchitecture = null,
        string? downloadDirectory = null,
        TimeSpan? checkTimeout = null)
    {
        _targetArchitecture = targetArchitecture ?? RuntimeInformation.ProcessArchitecture;
        _appcastUrlOverride = NormalizeOptional(appcastUrlOverride)
            ?? NormalizeOptional(Environment.GetEnvironmentVariable("CROSSPASTE_SPARKLE_APPCAST_URL"));
        _publicEd25519Key = ResolvePublicEd25519Key(publicEd25519KeyOverride);
        _downloadDirectory = string.IsNullOrWhiteSpace(downloadDirectory)
            ? Path.Combine(Path.GetTempPath(), "CrossPaste", "updates")
            : downloadDirectory;
        _checkTimeout = checkTimeout ?? TimeSpan.FromSeconds(15);

        var isStore = isPackagedStoreAppOverride ?? WindowsPackageIdentityDetector.IsPackagedStoreApp();
        if (isStore)
        {
            Channel = WindowsUpdateChannel.Store;
        }
        else if (StrictEd25519SoftwareDownloadVerifier.IsValidBase64Ed25519PublicKey(_publicEd25519Key))
        {
            Channel = WindowsUpdateChannel.Sparkle;
        }
        else
        {
            Channel = WindowsUpdateChannel.ManualFallback;
        }
    }

    public WindowsUpdateChannel Channel { get; }
    public bool IsSparkleActive => Channel == WindowsUpdateChannel.Sparkle;

    public async Task<SparkleCheckOutcome> CheckForUpdatesAsync(
        SettingsSnapshot settings,
        string appcastUrl,
        string releasesFallbackUrl,
        CancellationToken cancellationToken)
    {
        if (!IsSparkleActive)
        {
            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }

        var effectiveUrl = _appcastUrlOverride ?? appcastUrl;
        if (string.IsNullOrWhiteSpace(effectiveUrl))
        {
            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }

        using var sparkle = CreateSparkleUpdater(
            settings,
            effectiveUrl,
            cancellationToken,
            out _);

        try
        {
            var info = await sparkle.CheckForUpdatesQuietly(ignoreSkippedVersions: true).ConfigureAwait(false);
            if (info is null)
            {
                return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
            }

            if (info.Status == UpdateStatus.UpdateAvailable && info.Updates is { Count: > 0 })
            {
                var latest = info.Updates[0];
                var version = string.IsNullOrWhiteSpace(latest.ShortVersion)
                    ? (latest.Version ?? string.Empty)
                    : latest.ShortVersion;
                var tag = string.IsNullOrWhiteSpace(latest.Version) ? version : latest.Version;
                var releaseUrl = !string.IsNullOrWhiteSpace(latest.ReleaseNotesLink)
                    ? latest.ReleaseNotesLink
                    : releasesFallbackUrl;
                var candidate = new SparkleUpdateCandidate(
                    Version: version,
                    Tag: tag,
                    DownloadUrl: latest.DownloadLink ?? string.Empty,
                    ReleaseUrl: releaseUrl,
                    Signature: latest.DownloadSignature ?? string.Empty,
                    RawItem: latest);
                return new SparkleCheckOutcome(Succeeded: true, HasUpdate: true, Candidate: candidate);
            }

            if (info.Status == UpdateStatus.UpdateNotAvailable)
            {
                return new SparkleCheckOutcome(Succeeded: true, HasUpdate: false, Candidate: null);
            }

            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }
        catch
        {
            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }
    }

    public async Task<SparkleDownloadOutcome> DownloadUpdateAsync(
        SettingsSnapshot settings,
        SparkleUpdateCandidate candidate,
        Action<int>? onProgressPercent,
        CancellationToken cancellationToken)
    {
        if (!IsSparkleActive)
        {
            return new SparkleDownloadOutcome(false, false, false, null, "Sparkle updater is not active.");
        }

        var item = candidate.RawItem ?? new AppCastItem
        {
            Version = candidate.Tag,
            ShortVersion = candidate.Version,
            DownloadLink = candidate.DownloadUrl,
            DownloadSignature = candidate.Signature,
            OperatingSystem = "windows",
        };

        Directory.CreateDirectory(_downloadDirectory);

        var tcs = new TaskCompletionSource<SparkleDownloadOutcome>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var linkedCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);

        using var sparkle = CreateSparkleUpdater(
            settings,
            _appcastUrlOverride ?? candidate.DownloadUrl,
            linkedCts.Token,
            out var fileDownloader);

        sparkle.TmpDownloadFilePath = _downloadDirectory;
        sparkle.UserInteractionMode = UserInteractionMode.DownloadNoInstall;

        lock (_downloadGate)
        {
            _activeDownloadUpdater = sparkle;
            _activeDownloadCts = linkedCts;
        }

        using var cancelRegistration = linkedCts.Token.Register(() =>
        {
            try
            {
                sparkle.CancelFileDownload();
            }
            catch
            {
                // Ignore cancel races.
            }
        });

        sparkle.DownloadMadeProgress += (_, _, args) =>
        {
            onProgressPercent?.Invoke(Math.Clamp(args.ProgressPercentage, 0, 100));
        };
        sparkle.DownloadFinished += (_, path) =>
        {
            onProgressPercent?.Invoke(100);
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: true,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: path,
                ErrorMessage: null));
        };
        sparkle.DownloadCanceled += (_, _) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: true,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: null));
        };
        sparkle.DownloadedFileIsCorrupt += (_, _) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: true,
                DownloadedFilePath: null,
                ErrorMessage: "Downloaded update failed Ed25519 signature verification."));
        };
        sparkle.DownloadedFileThrewWhileCheckingSignature += (_, _) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: true,
                DownloadedFilePath: null,
                ErrorMessage: "Error validating Ed25519 signature of downloaded update."));
        };
        sparkle.DownloadHadError += (_, _, ex) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: ex?.Message ?? "Download failed."));
        };

        try
        {
            await sparkle.InitAndBeginDownload(item).ConfigureAwait(false);
            return await tcs.Task.ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return new SparkleDownloadOutcome(false, true, false, null, null);
        }
        catch (Exception ex)
        {
            return new SparkleDownloadOutcome(false, false, false, null, ex.Message);
        }
        finally
        {
            lock (_downloadGate)
            {
                if (ReferenceEquals(_activeDownloadUpdater, sparkle))
                {
                    _activeDownloadUpdater = null;
                }
                if (ReferenceEquals(_activeDownloadCts, linkedCts))
                {
                    _activeDownloadCts = null;
                }
            }
            fileDownloader.Dispose();
        }
    }

    public async Task<bool> InstallUpdateAsync(
        SparkleUpdateCandidate candidate,
        string downloadedFilePath,
        Func<Task> closeApplicationAsync,
        CancellationToken cancellationToken)
    {
        if (!IsSparkleActive || string.IsNullOrWhiteSpace(downloadedFilePath) || !File.Exists(downloadedFilePath))
        {
            return false;
        }

        var item = candidate.RawItem ?? new AppCastItem
        {
            Version = candidate.Tag,
            ShortVersion = candidate.Version,
            DownloadLink = candidate.DownloadUrl,
            DownloadSignature = candidate.Signature,
            OperatingSystem = "windows",
        };

        var failed = false;
        using var sparkle = CreateSparkleUpdater(
            SettingsStore.DefaultSnapshot(),
            _appcastUrlOverride ?? candidate.DownloadUrl,
            cancellationToken,
            out var fileDownloader);

        try
        {
            sparkle.RelaunchAfterUpdate = true;
            sparkle.ShouldKillParentProcessWhenStartingInstaller = true;
            sparkle.InstallUpdateFailed += (_, _) => failed = true;
            sparkle.DownloadedFileThrewWhileCheckingSignature += (_, _) => failed = true;
            sparkle.CloseApplicationAsync += async () =>
            {
                await closeApplicationAsync().ConfigureAwait(false);
            };

            await sparkle.InstallUpdate(item, downloadedFilePath).ConfigureAwait(false);
            return !failed;
        }
        catch
        {
            return false;
        }
        finally
        {
            fileDownloader.Dispose();
        }
    }

    public void CancelDownload()
    {
        lock (_downloadGate)
        {
            try
            {
                _activeDownloadCts?.Cancel();
            }
            catch
            {
                // Ignore races.
            }

            try
            {
                _activeDownloadUpdater?.CancelFileDownload();
            }
            catch
            {
                // Ignore races.
            }
        }
    }

    public void Dispose()
    {
        CancelDownload();
    }

    private SparkleUpdater CreateSparkleUpdater(
        SettingsSnapshot settings,
        string appcastUrl,
        CancellationToken cancellationToken,
        out CrossPasteUpdateFileDownloader fileDownloader)
    {
        var verifier = new StrictEd25519SoftwareDownloadVerifier(_publicEd25519Key);
        var dataDownloader = new CrossPasteAppCastDataDownloader(settings, _checkTimeout, cancellationToken);
        fileDownloader = new CrossPasteUpdateFileDownloader(settings);

        var sparkle = new SparkleUpdater(appcastUrl, verifier, referenceAssembly: null, factory: null)
        {
            UIFactory = null,
            Configuration = new InMemorySparkleConfiguration(settings.AppVersion),
            AppCastDataDownloader = dataDownloader,
            UpdateDownloader = fileDownloader,
            CheckServerFileName = false,
            UseNotificationToast = false,
            UserInteractionMode = UserInteractionMode.DownloadNoInstall,
        };
        sparkle.AppCastHelper.AppCastFilter = new CrossPasteWindowsAppCastFilter(
            targetArch: _targetArchitecture,
            requireSignature: true);
        return sparkle;
    }

    private static string? ResolvePublicEd25519Key(string? explicitOverride)
    {
        var direct = NormalizeOptional(explicitOverride);
        if (direct is not null)
        {
            return direct;
        }

        var fromEnv = NormalizeOptional(Environment.GetEnvironmentVariable("CROSSPASTE_SPARKLE_PUBLIC_ED_KEY"));
        if (fromEnv is not null)
        {
            return fromEnv;
        }

        try
        {
            var pubKeyPath = Path.Combine(AppContext.BaseDirectory, "NetSparkle_Ed25519.pub");
            if (File.Exists(pubKeyPath))
            {
                return NormalizeOptional(File.ReadAllText(pubKeyPath));
            }
        }
        catch
        {
            // Ignore unreadable key file.
        }

        return null;
    }

    private static string? NormalizeOptional(string? value)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            return null;
        }

        return value.Trim();
    }
}
