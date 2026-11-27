using System.Net;
using CrossPaste.FFI;

namespace CrossPaste.Core;

public enum ManualProxyResolutionStatus
{
    Disabled,
    Valid,
    Invalid,
}

public readonly record struct ManualProxyResolution(
    ManualProxyResolutionStatus Status,
    Uri? ProxyUri);

/// <summary>
/// Native Windows update checker matching Kotlin <c>UpdateMetadataFetcher.kt</c>,
/// <c>DesktopAppUpdateService.kt</c>, and macOS <c>UpdateCheckStore.swift</c>.
///
/// Uses <see cref="SocketsHttpHandler"/> (honoring optional manual HTTP/SOCKS5 proxy settings from
/// <see cref="SettingsSnapshot"/>) to query <c>metadata.properties</c> first and fall back to
/// <c>https://crosspaste.com/api/desktop.json</c>, delegating version parsing and semver evaluation
/// to Rust <c>crosspaste-ui-core</c>.
/// </summary>
public sealed class UpdateCheckStore
{
    private const int MaxResponseBytes = 256 * 1024;
    private static readonly TimeSpan DefaultRequestTimeout = TimeSpan.FromSeconds(12);

    private readonly IUiDispatcher _dispatcher;
    private readonly Action<string> _openUrl;
    private readonly Func<UpdateEndpoints> _getEndpoints;
    private readonly Func<SettingsSnapshot, string, CancellationToken, Task<string?>> _fetchTextAsync;
    private readonly Func<string, string, UpdateCheckEvaluation?> _evalMetadataProperties;
    private readonly Func<string, string, UpdateCheckEvaluation?> _evalVersionJson;

    private bool _isChecking;
    private UpdateCheckEvaluation? _latestEvaluation;
    private bool _showUpdateDialog;
    private string? _dismissedVersion;

    public UpdateCheckStore(
        IUiDispatcher dispatcher,
        Action<string> openUrl,
        Func<UpdateEndpoints>? getEndpoints = null,
        Func<SettingsSnapshot, string, CancellationToken, Task<string?>>? fetchTextAsync = null,
        Func<string, string, UpdateCheckEvaluation?>? evalMetadataProperties = null,
        Func<string, string, UpdateCheckEvaluation?>? evalVersionJson = null,
        TimeSpan? requestTimeout = null)
    {
        _dispatcher = dispatcher;
        _openUrl = openUrl;
        _getEndpoints = getEndpoints ?? DefaultEndpoints;
        var effectiveTimeout = requestTimeout is TimeSpan t && t > TimeSpan.Zero
            ? t
            : DefaultRequestTimeout;
        _fetchTextAsync = fetchTextAsync
            ?? ((settings, url, ct) => FetchTextDefaultAsync(settings, url, effectiveTimeout, ct));
        _evalMetadataProperties = evalMetadataProperties ?? CrosspasteFfiMethods.EvaluateUpdateMetadataProperties;
        _evalVersionJson = evalVersionJson ?? CrosspasteFfiMethods.EvaluateUpdateVersionJson;
    }

    public event Action? StateChanged;

    /// <summary>
    /// Called when an update is available and the shell should ensure the Main Window is visible.
    /// </summary>
    public Action? OnRequestShowMainWindowForUpdate { get; set; }

    /// <summary>
    /// Called when a user-initiated check finds no newer version.
    /// </summary>
    public Action<string>? OnUserCheckUpToDate { get; set; }

    /// <summary>
    /// Called when a user-initiated check cannot proceed due to an invalid manual proxy configuration.
    /// </summary>
    public Action<string>? OnUserCheckError { get; set; }

    public bool IsChecking => _isChecking;
    public UpdateCheckEvaluation? LatestEvaluation => _latestEvaluation;
    public bool ShowUpdateDialog => _showUpdateDialog;

    public void DismissDialog()
    {
        if (_latestEvaluation is not null)
        {
            _dismissedVersion = _latestEvaluation.LatestVersion;
        }

        if (_showUpdateDialog)
        {
            _showUpdateDialog = false;
            StateChanged?.Invoke();
        }
    }

    public void OpenReleasePage()
    {
        var url = _latestEvaluation?.ReleaseUrl ?? _getEndpoints().ReleasesUrl;
        if (!string.IsNullOrWhiteSpace(url))
        {
            _openUrl(url);
        }

        if (_showUpdateDialog)
        {
            _showUpdateDialog = false;
            StateChanged?.Invoke();
        }
    }

    public void CheckForUpdates(
        SettingsSnapshot settings,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        bool userInitiated)
    {
        _ = CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated);
    }

    public Task CheckForUpdatesAsync(
        SettingsSnapshot settings,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        bool userInitiated,
        CancellationToken cancellationToken = default)
    {
        if (_isChecking)
        {
            return Task.CompletedTask;
        }

        // Never bypass an explicitly enabled manual proxy when saved settings are malformed.
        var proxyResolution = ResolveManualProxy(settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            if (userInitiated)
            {
                var errorText = localeStore.T("add_device_check_address");
                notificationStore.PushLocal(
                    title: errorText,
                    messageType: NotificationMessageType.Error,
                    durationMs: 4_000);
                OnUserCheckError?.Invoke(errorText);
            }
            return Task.CompletedTask;
        }

        _isChecking = true;
        StateChanged?.Invoke();

        var endpoints = _getEndpoints();
        var currentVersion = settings.AppVersion;

        return Task.Run(async () =>
        {
            UpdateCheckEvaluation? evaluation = null;
            try
            {
                evaluation = await FetchAndEvaluateAsync(
                    settings,
                    endpoints,
                    currentVersion,
                    cancellationToken).ConfigureAwait(false);
            }
            catch
            {
                evaluation = null;
            }

            _dispatcher.TryEnqueue(() =>
            {
                _isChecking = false;

                if (evaluation is null)
                {
                    StateChanged?.Invoke();
                    if (userInitiated && !string.IsNullOrWhiteSpace(endpoints.ReleasesUrl))
                    {
                        _openUrl(endpoints.ReleasesUrl);
                    }
                    return;
                }

                _latestEvaluation = evaluation;
                if (evaluation.HasUpdate)
                {
                    if (userInitiated
                        || !string.Equals(_dismissedVersion, evaluation.LatestVersion, StringComparison.Ordinal))
                    {
                        _showUpdateDialog = true;
                        StateChanged?.Invoke();
                        OnRequestShowMainWindowForUpdate?.Invoke();
                        return;
                    }
                }
                else if (userInitiated)
                {
                    var upToDateText = localeStore.T("no_new_version_available");
                    notificationStore.PushLocal(
                        title: upToDateText,
                        messageType: NotificationMessageType.Info,
                        durationMs: 3_000);
                    StateChanged?.Invoke();
                    OnUserCheckUpToDate?.Invoke(upToDateText);
                    return;
                }

                StateChanged?.Invoke();
            });
        }, cancellationToken);
    }

    /// <summary>
    /// Distinguishes manual proxy disabled, valid, and invalid configurations so callers never
    /// silently fall back to direct/system connections when manual proxy is enabled with bad data.
    /// </summary>
    public static ManualProxyResolution ResolveManualProxy(SettingsSnapshot settings)
    {
        if (!settings.UseManualProxy)
        {
            return new ManualProxyResolution(ManualProxyResolutionStatus.Disabled, null);
        }

        return ProxySettingsHelper.TryBuildManualProxyUri(
            settings.ProxyType,
            settings.ProxyHost,
            settings.ProxyPort,
            out var uri)
            ? new ManualProxyResolution(ManualProxyResolutionStatus.Valid, uri)
            : new ManualProxyResolution(ManualProxyResolutionStatus.Invalid, null);
    }

    /// <summary>
    /// Builds a proxy URI when manual proxy settings are enabled and valid, or <c>null</c> otherwise.
    /// </summary>
    public static Uri? TryBuildManualProxyUri(SettingsSnapshot settings) =>
        ResolveManualProxy(settings).ProxyUri;

    private static UpdateEndpoints DefaultEndpoints()
    {
        try
        {
            return CrosspasteFfiMethods.UpdateEndpoints();
        }
        catch
        {
            return new UpdateEndpoints(
                MetadataPropertiesUrl: "https://oss.crosspaste.com/site/metadata.properties",
                VersionApiUrl: "https://crosspaste.com/api/desktop.json",
                ReleasesUrl: "https://github.com/CrossPaste/crosspaste-desktop/releases");
        }
    }

    private async Task<UpdateCheckEvaluation?> FetchAndEvaluateAsync(
        SettingsSnapshot settings,
        UpdateEndpoints endpoints,
        string currentVersion,
        CancellationToken cancellationToken)
    {
        var metadataBody = await _fetchTextAsync(settings, endpoints.MetadataPropertiesUrl, cancellationToken)
            .ConfigureAwait(false);
        if (!string.IsNullOrEmpty(metadataBody))
        {
            var evaluated = _evalMetadataProperties(currentVersion, metadataBody);
            if (evaluated is not null)
            {
                return evaluated;
            }
        }

        var jsonBody = await _fetchTextAsync(settings, endpoints.VersionApiUrl, cancellationToken)
            .ConfigureAwait(false);
        if (!string.IsNullOrEmpty(jsonBody))
        {
            var evaluated = _evalVersionJson(currentVersion, jsonBody);
            if (evaluated is not null)
            {
                return evaluated;
            }
        }

        return null;
    }

    private static async Task<string?> FetchTextDefaultAsync(
        SettingsSnapshot settings,
        string urlString,
        TimeSpan requestTimeout,
        CancellationToken cancellationToken)
    {
        if (!Uri.TryCreate(urlString, UriKind.Absolute, out var uri))
        {
            return null;
        }

        using var requestCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        requestCts.CancelAfter(requestTimeout);
        var effectiveToken = requestCts.Token;

        var connectTimeout = requestTimeout < TimeSpan.FromSeconds(10)
            ? requestTimeout
            : TimeSpan.FromSeconds(10);

        var proxyResolution = ResolveManualProxy(settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            return null;
        }

        using var handler = new SocketsHttpHandler
        {
            ConnectTimeout = connectTimeout,
            AllowAutoRedirect = true,
            AutomaticDecompression = DecompressionMethods.GZip | DecompressionMethods.Deflate,
        };

        if (proxyResolution.Status == ManualProxyResolutionStatus.Valid && proxyResolution.ProxyUri is Uri proxyUri)
        {
            handler.UseProxy = true;
            handler.Proxy = new WebProxy(proxyUri);
        }

        using var client = new HttpClient(handler, disposeHandler: false)
        {
            // Enforce one end-to-end deadline (headers + body reads) through requestCts.
            Timeout = Timeout.InfiniteTimeSpan,
        };
        client.DefaultRequestHeaders.CacheControl = new System.Net.Http.Headers.CacheControlHeaderValue
        {
            NoCache = true,
            NoStore = true,
        };

        try
        {
            using var response = await client.GetAsync(
                uri,
                HttpCompletionOption.ResponseHeadersRead,
                effectiveToken).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode)
            {
                return null;
            }

            if (response.Content.Headers.ContentLength is long contentLength && contentLength > MaxResponseBytes)
            {
                return null;
            }

            await using var stream = await response.Content.ReadAsStreamAsync(effectiveToken).ConfigureAwait(false);
            using var memory = new MemoryStream();
            var buffer = new byte[4096];
            int read;
            while ((read = await stream.ReadAsync(buffer, effectiveToken).ConfigureAwait(false)) > 0)
            {
                if (memory.Length + read > MaxResponseBytes)
                {
                    return null;
                }
                memory.Write(buffer, 0, read);
            }

            return System.Text.Encoding.UTF8.GetString(memory.ToArray());
        }
        catch
        {
            return null;
        }
    }
}
