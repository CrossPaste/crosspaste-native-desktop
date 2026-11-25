using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using WinRT.Interop;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 Windows WinUI 3 implementation of Kotlin's centered <c>600 × 700</c> Main Window
/// (<c>MainWindow.kt</c>, <c>CrossPasteMainWindowContent.kt</c>, <c>MainMenuView.kt</c>,
/// <c>WindowDecoration.kt</c>).
/// </summary>
public sealed partial class CrossPasteMainWindow : Window
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly MainWindowRouter _router;
    private readonly Action<double> _onPreviewSearchWindowHeight;
    private readonly Action _onEndSearchWindowHeightPreview;
    private readonly Action _onQuitApplication;

    private readonly nint _hwnd;
    private readonly NotificationToastOverlay _toastOverlay;
    private readonly List<Action> _activeRouteCleanups = new();

    private ThemePalette _palette;
    private SettingsSnapshot? _lastAppliedSettings;
    private MainWindowRoute? _lastRenderedRoute;
    private bool _hasShownOnce;
    private PixelRect? _lastPixelRect;
    private bool _alwaysOnTop;
    private bool _isVisible;
    private bool _allowClose;
    private bool _isBackHeaderHovered;

    public CrossPasteMainWindow(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        Action<double> onPreviewSearchWindowHeight,
        Action onEndSearchWindowHeightPreview,
        Action onQuitApplication,
        MainWindowRoute initialRoute = MainWindowRoute.Settings)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _router = new MainWindowRouter(initialRoute);
        _onPreviewSearchWindowHeight = onPreviewSearchWindowHeight;
        _onEndSearchWindowHeightPreview = onEndSearchWindowHeightPreview;
        _onQuitApplication = onQuitApplication;

        InitializeComponent();

        _hwnd = WindowNative.GetWindowHandle(this);
        _palette = ResolveCurrentPalette();

        _toastOverlay = new NotificationToastOverlay(_notificationStore, _palette, topPadding: 68.0);
        NotificationOverlayHost.Children.Add(_toastOverlay);

        _router.RouteChanged += OnRouteChanged;
        _settingsStore.SettingsChanged += OnSettingsChanged;
        _settingsStore.ErrorChanged += OnSettingsErrorChanged;
        _localeStore.LocaleChanged += OnLocaleChanged;
        _notificationStore.StateChanged += OnNotificationStateChanged;

        ConfigureWindow();
        ApplyVisualsAndRebuild();
    }

    public bool IsWindowVisible => _isVisible;
    public MainWindowRoute CurrentRoute => _router.CurrentRoute;

    public void ShowRoute(MainWindowRoute? route = null)
    {
        if (route is MainWindowRoute target)
        {
            _router.NavigateAndClearStack(target);
        }

        PositionAndClampWindow();
        ApplyAlwaysOnTop();
        ApplyThemeAndChrome();
        RebuildRouteContent();

        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwShow);
        Activate();
        Win32Interop.SetForegroundWindow(_hwnd);
        _isVisible = true;
    }

    public void HideWindow()
    {
        if (Win32Interop.GetWindowPixelRect(_hwnd) is PixelRect rect)
        {
            _lastPixelRect = rect;
        }

        RunActiveRouteCleanups();
        _onEndSearchWindowHeightPreview();
        _isVisible = false;
        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
    }

    public void CloseForShutdown()
    {
        _allowClose = true;
        RunActiveRouteCleanups();
        _toastOverlay.Detach();

        _router.RouteChanged -= OnRouteChanged;
        _settingsStore.SettingsChanged -= OnSettingsChanged;
        _settingsStore.ErrorChanged -= OnSettingsErrorChanged;
        _localeStore.LocaleChanged -= OnLocaleChanged;
        _notificationStore.StateChanged -= OnNotificationStateChanged;

        try
        {
            Close();
        }
        catch
        {
            // Ignore shutdown close races.
        }
    }

    private void ConfigureWindow()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        if (Win32Interop.ResolveTrayIconPath() is { } iconPath)
        {
            appWindow.SetIcon(iconPath);
        }

        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsResizable = false;
            presenter.IsMinimizable = false;
            presenter.IsMaximizable = false;
            presenter.SetBorderAndTitleBar(hasBorder: true, hasTitleBar: false);
        }

        appWindow.Closing += (_, args) =>
        {
            if (!_allowClose)
            {
                args.Cancel = true;
                HideWindow();
            }
        };

        appWindow.Changed += (_, args) =>
        {
            if (args.DidPositionChange && _isVisible && Win32Interop.GetWindowPixelRect(_hwnd) is PixelRect rect)
            {
                _lastPixelRect = rect;
            }
        };

        PositionAndClampWindow();
    }

    private void PositionAndClampWindow()
    {
        PixelRect targetRect;
        if (_hasShownOnce && _lastPixelRect is PixelRect prev)
        {
            var (workArea, dpiScale) = Win32Interop.GetWorkAreaMetricsForWindow(_hwnd);
            targetRect = MainWindowMetrics.ReclampedPixelRect(prev, workArea, dpiScale);
        }
        else
        {
            var (workArea, dpiScale) = Win32Interop.GetPrimaryWorkAreaMetrics(_hwnd);
            targetRect = MainWindowMetrics.CenteredPixelRect(workArea, dpiScale);
            _hasShownOnce = true;
        }

        _lastPixelRect = targetRect;
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        appWindow.MoveAndResize(new RectInt32(targetRect.X, targetRect.Y, targetRect.Width, targetRect.Height));
    }

    private void ApplyAlwaysOnTop()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = _alwaysOnTop;
        }
    }

    private ThemePalette ResolveCurrentPalette()
    {
        var isSystemDark = Application.Current.RequestedTheme == ApplicationTheme.Dark;
        return ThemePaletteHelper.Resolve(_settingsStore.Snapshot.ThemeMode, isSystemDark);
    }

    private void OnRouteChanged()
    {
        UpdateTopDecorationBar();
        RebuildSidebar();
        RebuildRouteContent();
    }

    private void OnSettingsChanged(SettingsSnapshot next)
    {
        var previous = _lastAppliedSettings;
        _lastAppliedSettings = next;

        // Avoid tearing down the Appearance page (and cancelling its 3-second Search Window height
        // preview timer or slider pointer capture) when only SearchWindowHeight changed.
        if (previous is not null
            && _router.CurrentRoute == MainWindowRoute.AppearanceSettings
            && previous.ThemeMode == next.ThemeMode
            && string.Equals(previous.Font, next.Font, StringComparison.Ordinal)
            && previous.ShowPastePanelButton == next.ShowPastePanelButton
            && previous.PastePanelButtonSize == next.PastePanelButtonSize
            && previous.SearchWindowHeight != next.SearchWindowHeight)
        {
            return;
        }

        ApplyVisualsAndRebuild();
    }

    private void OnSettingsErrorChanged(string? _)
    {
        UpdateErrorBanner();
    }

    private void OnLocaleChanged(LocaleSnapshot _)
    {
        ApplyVisualsAndRebuild();
    }

    private void OnNotificationStateChanged()
    {
        NotificationBadgeDot.Visibility = _notificationStore.HasSavedNotifications
            ? Visibility.Visible
            : Visibility.Collapsed;
    }

    private void ApplyVisualsAndRebuild()
    {
        _lastAppliedSettings = _settingsStore.Snapshot;
        ApplyThemeAndChrome();
        RebuildSidebar();
        UpdateTopDecorationBar();
        UpdateErrorBanner();
        RebuildRouteContent();
    }

    private void ApplyThemeAndChrome()
    {
        _palette = ResolveCurrentPalette();
        var fontUri = _settingsStore.Snapshot.Font;

        RootGrid.RequestedTheme = _settingsStore.Snapshot.ThemeMode switch
        {
            ThemeMode.Dark => ElementTheme.Dark,
            ThemeMode.Light => ElementTheme.Light,
            _ => ElementTheme.Default,
        };
        RootGrid.FlowDirection = _localeStore.IsRightToLeft
            ? FlowDirection.RightToLeft
            : FlowDirection.LeftToRight;

        Win32Interop.ApplyWindowsRoundedCorners(_hwnd, _palette.IsDark);

        SidebarColumn.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SidebarBackground);
        ColumnDivider.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant);
        ContentColumn.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.ContentBackground);

        NotificationBellIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        NotificationBadgeDot.Fill = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        NotificationBadgeDot.Visibility = _notificationStore.HasSavedNotifications
            ? Visibility.Visible
            : Visibility.Collapsed;
        ToolTipService.SetToolTip(NotificationBellButton, _localeStore.T("notification_center"));

        PinTopIcon.Icon = _alwaysOnTop ? CrossPasteIcon.PushPinFilled : CrossPasteIcon.PushPin;
        PinTopIcon.Foreground = ThemeBrushHelper.BrushFromArgb(
            _alwaysOnTop ? _palette.Scheme.Primary : _palette.Scheme.OnSurface);
        PinTopButton.Background = _alwaysOnTop
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);
        ToolTipService.SetToolTip(PinTopButton, _localeStore.T("always_on_top"));

        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        ToolTipService.SetToolTip(CloseWindowButton, _localeStore.T("hide_window"));

        ThemeBrushHelper.ApplyFontFamily(HeaderTitleText, fontUri);
        ThemeBrushHelper.ApplyFontFamily(ErrorBannerText, fontUri);
        _toastOverlay.UpdateAppearance(_palette, fontUri);
    }

    private void UpdateTopDecorationBar()
    {
        var canBack = _router.CanNavigateBack;
        HeaderBackIcon.Visibility = canBack ? Visibility.Visible : Visibility.Collapsed;
        HeaderBackIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        HeaderTitleText.Text = _localeStore.T(MainWindowRouteMetadata.TitleKey(_router.CurrentRoute));
        HeaderTitleText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        UpdateBackHeaderVisualState();
    }

    private void UpdateBackHeaderVisualState()
    {
        var highlight = _isBackHeaderHovered && _router.CanNavigateBack;
        HeaderTitleBorder.Background = highlight
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.16)
            : new SolidColorBrush(Colors.Transparent);
        HeaderTitleStack.Padding = new Thickness(highlight ? 8 : 0, 6, 16, 6);
    }

    private void UpdateErrorBanner()
    {
        var message = _settingsStore.LastErrorMessage;
        if (string.IsNullOrWhiteSpace(message))
        {
            ErrorBannerBorder.Visibility = Visibility.Collapsed;
            return;
        }

        ErrorBannerBorder.Visibility = Visibility.Visible;
        ErrorBannerBorder.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.ErrorContainer);
        ErrorBannerIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
        ErrorBannerText.Text = message;
        ErrorBannerText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
        ErrorBannerCloseIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
    }

    private void RebuildSidebar()
    {
        PrimaryNavStack.Children.Clear();
        SecondaryNavStack.Children.Clear();

        // Top primary group (height 36, icon 18, font 14)
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Devices, CrossPasteIcon.Devices, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.PairingCode, CrossPasteIcon.VpnKey, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Settings, CrossPasteIcon.Settings, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Extension, CrossPasteIcon.Extension, compact: false));

        // Bottom secondary group (divider + height 34, icon 16, font 13)
        SecondaryNavStack.Children.Add(new Border
        {
            Height = 1,
            Margin = new Thickness(4, 0, 4, 4),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
        });

        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ImportData, CrossPasteIcon.Download, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ExportData, CrossPasteIcon.Upload, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ShortcutKeys, CrossPasteIcon.Keyboard, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Share, CrossPasteIcon.Share, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.About, CrossPasteIcon.Info, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ChangeLog, CrossPasteIcon.AutoAwesome, compact: true));

        SecondaryNavStack.Children.Add(BuildSidebarActionRow(
            title: _localeStore.T("check_for_updates"),
            icon: CrossPasteIcon.Refresh,
            selected: false,
            compact: true,
            tintArgb: null,
            onClick: () => Win32Interop.OpenShellTarget("https://github.com/CrossPaste/crosspaste-desktop/releases")));

        SecondaryNavStack.Children.Add(BuildSidebarActionRow(
            title: _localeStore.T("quit"),
            icon: CrossPasteIcon.ExitToApp,
            selected: false,
            compact: true,
            tintArgb: _palette.Scheme.Error,
            onClick: _onQuitApplication));
    }

    private UIElement BuildSidebarRouteRow(MainWindowRoute route, CrossPasteIcon icon, bool compact)
    {
        var selected = _router.SidebarRoot == route;
        return BuildSidebarActionRow(
            title: _localeStore.T(MainWindowRouteMetadata.TitleKey(route)),
            icon: icon,
            selected: selected,
            compact: compact,
            tintArgb: null,
            onClick: () => _router.NavigateAndClearStack(route));
    }

    private Button BuildSidebarActionRow(
        string title,
        CrossPasteIcon icon,
        bool selected,
        bool compact,
        uint? tintArgb,
        Action onClick)
    {
        var rowHeight = compact ? 34.0 : 36.0;
        var iconSize = compact ? 16.0 : 18.0;
        var fontSize = compact ? 13.0 : 14.0;
        var fgArgb = tintArgb ?? (selected ? _palette.Scheme.OnPrimaryContainer : _palette.Scheme.OnSurfaceVariant);

        var row = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 10,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.Children.Add(new CrossPasteIconView
        {
            Icon = icon,
            IconSize = iconSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb),
        });
        row.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font),
            FontSize = fontSize,
            FontWeight = selected ? FontWeights.Medium : FontWeights.Normal,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            VerticalAlignment = VerticalAlignment.Center,
        });

        var baseBg = selected
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);

        var hoverBg = selected
            ? baseBg
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.06);

        var btn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Height = rowHeight,
            MinHeight = rowHeight,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = baseBg,
            Content = row,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        btn.Resources["ButtonBackgroundPressed"] = hoverBg;
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private void RebuildRouteContent()
    {
        var currentRoute = _router.CurrentRoute;
        var isSameRoute = _lastRenderedRoute == currentRoute;

        double? savedScrollOffset = null;
        string? savedFocusTag = null;
        if (isSameRoute)
        {
            if (RouteContentHost.Content is ScrollViewer existingScroll && existingScroll.VerticalOffset > 0)
            {
                savedScrollOffset = existingScroll.VerticalOffset;
            }

            if (RootGrid.XamlRoot is not null
                && FocusManager.GetFocusedElement(RootGrid.XamlRoot) is FrameworkElement focused
                && focused.Tag is string tag)
            {
                savedFocusTag = tag;
            }
        }

        RunActiveRouteCleanups();

        var ctx = new SettingsPageContext(
            LocaleStore: _localeStore,
            SettingsStore: _settingsStore,
            NotificationStore: _notificationStore,
            Router: _router,
            Palette: _palette,
            OwnerHwnd: _hwnd,
            GetXamlRoot: () => RootGrid.XamlRoot,
            OnPreviewSearchWindowHeight: _onPreviewSearchWindowHeight,
            OnEndSearchWindowHeightPreview: _onEndSearchWindowHeightPreview,
            OnRebuildCurrentPage: RebuildRouteContent,
            RegisterCleanup: cleanup => _activeRouteCleanups.Add(cleanup));

        var nextContent = SettingsPagesBuilder.BuildRouteContent(currentRoute, ctx);
        _lastRenderedRoute = currentRoute;
        RouteContentHost.Content = nextContent;
        RouteContentHost.IsHitTestVisible = _settingsStore.IsAttached || _settingsStore.AllowOfflineMutations;
        RouteContentHost.Opacity = (_settingsStore.IsAttached || _settingsStore.AllowOfflineMutations) ? 1.0 : 0.6;

        if (isSameRoute && (savedScrollOffset.HasValue || savedFocusTag is not null) && nextContent is FrameworkElement fe)
        {
            var restoreOffset = savedScrollOffset;
            var restoreTag = savedFocusTag;
            RoutedEventHandler? onLoaded = null;
            onLoaded = (_, _) =>
            {
                fe.Loaded -= onLoaded;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (!ReferenceEquals(RouteContentHost.Content, nextContent))
                    {
                        return;
                    }

                    if (restoreTag is not null
                        && FindControlByTag(nextContent, restoreTag) is Control targetControl
                        && targetControl.IsEnabled)
                    {
                        _ = targetControl.Focus(FocusState.Programmatic);
                    }

                    if (restoreOffset is double offset && nextContent is ScrollViewer nextScroll)
                    {
                        nextScroll.UpdateLayout();
                        nextScroll.ChangeView(null, offset, null, disableAnimation: true);
                    }
                });
            };
            fe.Loaded += onLoaded;
        }
    }

    private static Control? FindControlByTag(DependencyObject root, string targetTag)
    {
        if (root is Control ctrl && ctrl.Tag is string tag && string.Equals(tag, targetTag, StringComparison.Ordinal))
        {
            return ctrl;
        }

        var count = VisualTreeHelper.GetChildrenCount(root);
        for (var i = 0; i < count; i++)
        {
            var found = FindControlByTag(VisualTreeHelper.GetChild(root, i), targetTag);
            if (found is not null)
            {
                return found;
            }
        }

        return null;
    }

    private void RunActiveRouteCleanups()
    {
        if (_activeRouteCleanups.Count == 0)
        {
            return;
        }

        var list = _activeRouteCleanups.ToArray();
        _activeRouteCleanups.Clear();
        foreach (var cleanup in list)
        {
            try
            {
                cleanup();
            }
            catch
            {
                // Ignore cleanup errors during navigation/teardown.
            }
        }
    }

    // =========================================================================
    // Window Chrome Event Handlers
    // =========================================================================

    private void DragStrip_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (!e.GetCurrentPoint(null).Properties.IsLeftButtonPressed)
        {
            return;
        }

        // Ignore clicks that originated inside interactive header buttons.
        if (e.OriginalSource is DependencyObject src
            && (IsDescendantOf(src, HeaderTitleBorder) && _router.CanNavigateBack
                || IsDescendantOf(src, NotificationBellButton)
                || IsDescendantOf(src, PinTopButton)
                || IsDescendantOf(src, CloseWindowButton)))
        {
            return;
        }

        e.Handled = true;
        Win32Interop.BeginWindowDrag(_hwnd);
    }

    private static bool IsDescendantOf(DependencyObject element, DependencyObject ancestor)
    {
        var current = element;
        while (current is not null)
        {
            if (ReferenceEquals(current, ancestor))
            {
                return true;
            }
            current = VisualTreeHelper.GetParent(current);
        }
        return false;
    }

    private void HeaderTitleBorder_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _isBackHeaderHovered = true;
        UpdateBackHeaderVisualState();
    }

    private void HeaderTitleBorder_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        _isBackHeaderHovered = false;
        UpdateBackHeaderVisualState();
    }

    private void HeaderTitleBorder_Tapped(object sender, TappedRoutedEventArgs e)
    {
        if (_router.CanNavigateBack)
        {
            e.Handled = true;
            _router.NavigateBack();
        }
    }

    private void NotificationBellButton_Click(object sender, RoutedEventArgs e)
    {
        _notificationStore.PushLocal(
            title: _localeStore.T("notification_center"),
            message: _localeStore.T("notification_center_empty"),
            messageType: NotificationMessageType.Info);
    }

    private void PinTopButton_Click(object sender, RoutedEventArgs e)
    {
        _alwaysOnTop = !_alwaysOnTop;
        ApplyAlwaysOnTop();
        ApplyThemeAndChrome();
    }

    private void CloseWindowButton_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        CloseWindowButton.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error);
        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnError);
    }

    private void CloseWindowButton_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        CloseWindowButton.Background = new SolidColorBrush(Colors.Transparent);
        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
    }

    private void CloseWindowButton_Tapped(object sender, TappedRoutedEventArgs e)
    {
        e.Handled = true;
        HideWindow();
    }

    private void ErrorBannerDismissButton_Click(object sender, RoutedEventArgs e)
    {
        _settingsStore.LastErrorMessage = null;
    }

    private void SidebarScrollViewer_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (e.NewSize.Height > 0)
        {
            SidebarInnerGrid.MinHeight = e.NewSize.Height;
        }
    }
}
