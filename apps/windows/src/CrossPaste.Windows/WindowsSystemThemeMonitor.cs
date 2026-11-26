using CrossPaste.Core;
using Microsoft.UI.Xaml;
using Microsoft.Win32;
using Windows.UI.ViewManagement;

namespace CrossPaste.Windows;

/// <summary>
/// Tracks Windows' live OS Dark/Light theme state independently of WinUI 3's startup-frozen
/// <see cref="Application.RequestedTheme"/>, and raises <see cref="SystemThemeChanged"/> on the
/// UI dispatcher whenever the user toggles Windows system theme while CrossPaste is running.
/// </summary>
internal sealed class WindowsSystemThemeMonitor : IDisposable
{
    private const string PersonalizeSubKey = @"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    private const string AppsUseLightThemeValue = "AppsUseLightTheme";

    private readonly IUiDispatcher _dispatcher;
    private readonly UISettings? _uiSettings;
    private bool _isSystemDark;
    private bool _disposed;

    public WindowsSystemThemeMonitor(IUiDispatcher dispatcher)
    {
        _dispatcher = dispatcher;
        try
        {
            _uiSettings = new UISettings();
            _uiSettings.ColorValuesChanged += OnColorValuesChanged;
        }
        catch
        {
            _uiSettings = null;
        }

        _isSystemDark = QueryLiveIsSystemDark();
    }

    public event Action<bool>? SystemThemeChanged;

    public bool IsSystemDark => _isSystemDark;

    /// <summary>
    /// Queries the current live Windows system dark-mode setting and updates <see cref="IsSystemDark"/>.
    /// </summary>
    public bool QueryIsSystemDark()
    {
        var live = QueryLiveIsSystemDark();
        _isSystemDark = live;
        return live;
    }

    /// <summary>
    /// Re-queries the live Windows theme (for example after <c>WM_SETTINGCHANGE</c> /
    /// <c>ImmersiveColorSet</c>) and raises <see cref="SystemThemeChanged"/> if it changed.
    /// </summary>
    public void Refresh()
    {
        if (_disposed)
        {
            return;
        }

        var next = QueryLiveIsSystemDark();
        if (next == _isSystemDark)
        {
            return;
        }

        _isSystemDark = next;
        SystemThemeChanged?.Invoke(next);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _disposed = true;
        if (_uiSettings is not null)
        {
            _uiSettings.ColorValuesChanged -= OnColorValuesChanged;
        }
    }

    private void OnColorValuesChanged(UISettings sender, object args)
    {
        if (_disposed)
        {
            return;
        }

        _dispatcher.TryEnqueue(Refresh);
    }

    private bool QueryLiveIsSystemDark()
    {
        if (_uiSettings is not null)
        {
            try
            {
                var fg = _uiSettings.GetColorValue(UIColorType.Foreground);
                return ThemePaletteHelper.IsLightForegroundRgb(fg.R, fg.G, fg.B);
            }
            catch
            {
                // Fall through to registry/Application fallback.
            }
        }

        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(PersonalizeSubKey, writable: false);
            if (key?.GetValue(AppsUseLightThemeValue) is int regValue
                && ThemePaletteHelper.IsAppsUseLightThemeDark(regValue) is bool isDark)
            {
                return isDark;
            }
        }
        catch
        {
            // Fall through to Application.Current fallback.
        }

        return Application.Current.RequestedTheme == ApplicationTheme.Dark;
    }
}
