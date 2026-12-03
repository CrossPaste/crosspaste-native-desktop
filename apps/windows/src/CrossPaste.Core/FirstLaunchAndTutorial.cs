namespace CrossPaste.Core;

/// <summary>
/// Pure first-launch decision logic mirroring Kotlin <c>CrossPasteWindows.kt</c>
/// (<c>handleFirstLaunch</c>) and <c>MainMenuView.kt</c> / <c>SideSearchInputView.kt</c>
/// (<c>firstLaunchCompleted &amp;&amp; config.showTutorial</c>).
/// </summary>
public static class FirstLaunchHandler
{
    public static void HandleFirstLaunch(
        bool firstLaunch,
        bool firstLaunchCompleted,
        Action showMainWindow,
        Action markFirstLaunchCompleted)
    {
        if (firstLaunch && !firstLaunchCompleted)
        {
            showMainWindow();
            markFirstLaunchCompleted();
        }
    }

    public static bool ShouldShowTutorialButton(bool firstLaunchCompleted, bool showTutorialConfig) =>
        firstLaunchCompleted && showTutorialConfig;
}

/// <summary>
/// Compliant Windows taskbar guidance helpers for helping users pin CrossPaste's system tray
/// icon via Windows Settings (<c>ms-settings:taskbar</c>) or drag-out from the overflow flyout.
/// Works identically across Windows 10/11 and all distribution channels (Installer, Portable ZIP, MSIX).
/// </summary>
public static class WindowsTaskbarSettings
{
    public const string TaskbarSettingsUri = "ms-settings:taskbar";

    public static bool OpenTaskbarSettings(Func<string, bool> openShellTarget)
    {
        ArgumentNullException.ThrowIfNull(openShellTarget);
        return openShellTarget(TaskbarSettingsUri);
    }
}

/// <summary>
/// Session-scoped visibility controller for the dismissible first-launch taskbar tray-icon tip
/// shown in the Windows main window.
/// </summary>
public sealed class FirstLaunchTrayPinTipState
{
    private bool _shown;
    private bool _dismissed;

    public bool IsVisible => _shown && !_dismissed;

    public bool ShouldShowOnRoute(MainWindowRoute route) =>
        IsVisible && route != MainWindowRoute.AppearanceSettings;

    public bool ShowForFirstLaunch()
    {
        if (_dismissed || _shown)
        {
            return false;
        }

        _shown = true;
        return true;
    }

    public bool Dismiss()
    {
        if (_dismissed)
        {
            return false;
        }

        var wasVisible = IsVisible;
        _dismissed = true;
        return wasVisible;
    }
}

/// <summary>
/// Builds locale-aware CrossPaste website URLs matching Kotlin <c>CrossPasteWebService.kt</c>
/// and macOS <c>CrossPasteWebURLBuilder</c>.
/// </summary>
public static class CrossPasteWebUrlBuilder
{
    public const string HomeUrl = "https://crosspaste.com";
    public const string ReleasesUrl = "https://github.com/CrossPaste/crosspaste-desktop/releases";
    public const string TutorialPath = "tutorial/pasteboard";
    public const string FaqPath = "FAQ";
    public const string DownloadPath = "download";

    /// <summary>
    /// Mirrors <c>CrossPasteWebService.resolveLocalePath</c>:
    /// Simplified Chinese (<c>zh</c>) maps to <c>/</c>, Japanese (<c>ja</c>) to <c>/ja/</c>,
    /// Spanish (<c>es</c>) to <c>/es/</c>, and all other locales fall back to <c>/en/</c>.
    /// </summary>
    public static string WebUrl(string? localeCode, string path = "")
    {
        var normalized = (localeCode ?? string.Empty).Trim().ToLowerInvariant();
        var localePath = normalized switch
        {
            "zh" => "/",
            "ja" => "/ja/",
            "es" => "/es/",
            _ => "/en/",
        };
        var trimmedPath = (path ?? string.Empty).TrimStart('/');
        return $"{HomeUrl}{localePath}{trimmedPath}";
    }

    public static string TutorialUrl(string? localeCode) => WebUrl(localeCode, TutorialPath);

    public static string FaqUrl(string? localeCode) => WebUrl(localeCode, FaqPath);

    public static string DownloadUrl(string? localeCode) => WebUrl(localeCode, DownloadPath);
}
