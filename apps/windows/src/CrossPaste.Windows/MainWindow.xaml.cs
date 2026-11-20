using System.Collections.ObjectModel;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Graphics;
using Windows.System;
using Windows.UI.Core;
using WinRT.Interop;

namespace CrossPaste.Windows;

public sealed partial class MainWindow : Window
{
    private const int HotKeyId = 0x4350;
    private const uint TrayIconId = 1;
    private const uint MenuCmdOpen = 1001;
    private const uint MenuCmdQuit = 1002;

    private readonly LaunchOptions _launchOptions;
    private readonly IUiDispatcher _dispatcher;
    private readonly AppLifecycleController _lifecycle;
    private readonly HistoryStore _historyStore;
    private readonly PasteActionController _pasteController;
    private readonly ObservableCollection<PasteCardListItem> _listItems = new();

    private readonly nint _hwnd;
    private nint _previousForegroundHwnd;
    private bool _isPanelVisible;
    private bool _isQuitting;
    private bool _suppressSelectionChanged;
    private string _syncStatusMenuLabel = "Sync: starting...";
    private string _registeredHotKeyLabel = "Alt+Shift+V";

    public MainWindow(LaunchOptions launchOptions)
    {
        _launchOptions = launchOptions;
        InitializeComponent();

        _dispatcher = new DispatcherQueueUiDispatcher(DispatcherQueue);
        _lifecycle = new AppLifecycleController(_dispatcher);
        _historyStore = new HistoryStore(_dispatcher);
        _pasteController = new PasteActionController(_dispatcher, new WindowsPasteKeystrokeDispatcher());

        _historyStore.StateChanged += OnHistoryStateChanged;
        HistoryListView.ItemsSource = _listItems;

        _hwnd = WindowNative.GetWindowHandle(this);
        ConfigureFloatingWindow();
        InstallPlatformHooks();
    }

    public void InitializeHost()
    {
        _lifecycle.Start(OnLifecycleStateChanged);
    }

    public void ShowPanel()
    {
        var currentForeground = Win32Interop.GetForegroundWindow();
        if (currentForeground != 0 && currentForeground != _hwnd)
        {
            _previousForegroundHwnd = currentForeground;
        }

        if (_lifecycle.ActiveHost is ICrossPasteHost host && !_historyStore.IsAttached)
        {
            _historyStore.Attach(host);
        }

        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwShow);
        Activate();
        Win32Interop.SetForegroundWindow(_hwnd);
        _isPanelVisible = true;
        SearchBox.Focus(FocusState.Programmatic);
    }

    public void HidePanel(bool restorePreviousFocus)
    {
        _isPanelVisible = false;
        _historyStore.Detach();
        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);

        if (restorePreviousFocus)
        {
            RestorePreviousForegroundWindow();
        }
    }

    public void TogglePanel()
    {
        if (_isPanelVisible)
        {
            HidePanel(restorePreviousFocus: true);
        }
        else
        {
            ShowPanel();
        }
    }

    public void ShutdownHostSynchronously()
    {
        _historyStore.Dispose();
        _lifecycle.ShutdownSynchronously();
    }

    private void ConfigureFloatingWindow()
    {
        var windowId = Win32InteropWindowId(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        var dpi = Win32Interop.GetDpiForWindow(_hwnd);
        var scale = dpi > 0 ? dpi / 96.0 : 1.0;
        appWindow.Resize(new SizeInt32(
            (int)Math.Round(460 * scale),
            (int)Math.Round(620 * scale)));

        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = true;
            presenter.IsResizable = true;
            presenter.IsMinimizable = false;
            presenter.IsMaximizable = false;
            presenter.SetBorderAndTitleBar(hasBorder: true, hasTitleBar: false);
        }

        Win32Interop.ApplyToolWindowStyle(_hwnd);

        appWindow.Closing += (_, args) =>
        {
            if (!_isQuitting)
            {
                args.Cancel = true;
                HidePanel(restorePreviousFocus: true);
            }
        };
    }

    private static WindowId Win32InteropWindowId(nint hwnd) =>
        Microsoft.UI.Win32Interop.GetWindowIdFromWindow(hwnd);

    private void InstallPlatformHooks()
    {
        Win32Interop.InstallWindowMessageHook(_hwnd, HandleWindowMessage);

        var hotKeyRegistered = Win32Interop.RegisterHotKey(
            _hwnd,
            HotKeyId,
            Win32Interop.ModAlt | Win32Interop.ModShift | Win32Interop.ModNoRepeat,
            Win32Interop.VkV);

        if (hotKeyRegistered)
        {
            _registeredHotKeyLabel = "Alt+Shift+V";
        }
        else if (Win32Interop.RegisterHotKey(
            _hwnd,
            HotKeyId,
            Win32Interop.ModControl | Win32Interop.ModAlt | Win32Interop.ModShift | Win32Interop.ModNoRepeat,
            Win32Interop.VkV))
        {
            _registeredHotKeyLabel = "Ctrl+Alt+Shift+V";
            SearchBox.PlaceholderText = $"Search clipboard history ({_registeredHotKeyLabel})...";
        }
        else
        {
            _registeredHotKeyLabel = "Unavailable";
            ShowNotice("Global hotkey Alt+Shift+V (and fallback Ctrl+Alt+Shift+V) is already registered.", InfoBarSeverity.Warning);
        }

        Win32Interop.AddTrayIcon(_hwnd, TrayIconId, "CrossPaste (starting...)");
    }

    private void CleanupPlatformHooks()
    {
        Win32Interop.UnregisterHotKey(_hwnd, HotKeyId);
        Win32Interop.RemoveTrayIcon(_hwnd, TrayIconId);
        Win32Interop.RemoveWindowMessageHook(_hwnd);
    }

    private bool HandleWindowMessage(uint msg, nuint wParam, nint lParam)
    {
        if (msg == Win32Interop.WmHotkey && (int)wParam == HotKeyId)
        {
            _dispatcher.TryEnqueue(TogglePanel);
            return true;
        }

        if (msg == Win32Interop.WmTrayIcon)
        {
            var trayEvent = (uint)(lParam.ToInt64() & 0xFFFF);
            if (trayEvent == Win32Interop.WmLButtonUp)
            {
                _dispatcher.TryEnqueue(TogglePanel);
                return true;
            }
            if (trayEvent is Win32Interop.WmRButtonUp or Win32Interop.WmContextMenu)
            {
                _dispatcher.TryEnqueue(OpenTrayContextMenu);
                return true;
            }
        }

        return false;
    }

    private void OpenTrayContextMenu()
    {
        var cmd = Win32Interop.ShowTrayContextMenu(_hwnd, _syncStatusMenuLabel, MenuCmdOpen, MenuCmdQuit);
        if (cmd == MenuCmdOpen)
        {
            ShowPanel();
        }
        else if (cmd == MenuCmdQuit)
        {
            QuitApplication();
        }
    }

    private void OnLifecycleStateChanged(HostLifecycleState state)
    {
        switch (state)
        {
            case HostLifecycleState.Starting:
                EmptyStateText.Text = "Starting CrossPaste...";
                break;

            case HostLifecycleState.Running running:
                ApplySyncStatus(running.SyncStatus);
                FooterStatusText.Text = $"Instance {running.AppInstanceId[..Math.Min(8, running.AppInstanceId.Length)]} · Enter: paste · Esc: close";
                if (_isPanelVisible && _lifecycle.ActiveHost is ICrossPasteHost host)
                {
                    _historyStore.Attach(host);
                }
                break;

            case HostLifecycleState.AlreadyRunning already:
                var pidText = string.IsNullOrEmpty(already.RunningPid)
                    ? "Another CrossPaste instance is already running."
                    : $"Another CrossPaste instance is already running (PID {already.RunningPid}).";
                _syncStatusMenuLabel = "Already running";
                ShowNotice(pidText, InfoBarSeverity.Warning);
                EmptyStateText.Text = pidText;
                if (_launchOptions.StartMinimized)
                {
                    QuitApplication();
                }
                break;

            case HostLifecycleState.Failed failed:
                _syncStatusMenuLabel = "Startup failed";
                ShowNotice(failed.Message, InfoBarSeverity.Error);
                EmptyStateText.Text = failed.Message;
                break;

            case HostLifecycleState.Stopped:
                _syncStatusMenuLabel = "Stopped";
                break;
        }
    }

    private void ApplySyncStatus(SyncStatus status)
    {
        switch (status)
        {
            case SyncStatus.Running running:
                SyncStatusBanner.IsOpen = false;
                _syncStatusMenuLabel = $"Sync: listening on port {running.Port}";
                Win32Interop.UpdateTrayIconTooltip(_hwnd, TrayIconId, $"CrossPaste (sync port {running.Port})");
                break;

            case SyncStatus.Unavailable unavailable:
                SyncStatusBanner.Message = unavailable.Reason;
                SyncStatusBanner.IsOpen = true;
                _syncStatusMenuLabel = $"Sync unavailable: {unavailable.Reason}";
                Win32Interop.UpdateTrayIconTooltip(_hwnd, TrayIconId, "CrossPaste (sync unavailable)");
                break;
        }
    }

    private void OnHistoryStateChanged()
    {
        _suppressSelectionChanged = true;
        try
        {
            _listItems.Clear();
            foreach (var item in _historyStore.Items)
            {
                _listItems.Add(new PasteCardListItem(item));
            }

            if (_historyStore.SelectedPasteId is long selectedId)
            {
                var idx = _listItems.ToList().FindIndex(i => i.Id == selectedId);
                HistoryListView.SelectedIndex = idx;
                if (idx >= 0)
                {
                    HistoryListView.ScrollIntoView(_listItems[idx]);
                }
            }
            else
            {
                HistoryListView.SelectedIndex = -1;
            }
        }
        finally
        {
            _suppressSelectionChanged = false;
        }

        if (!string.IsNullOrEmpty(_historyStore.LastError))
        {
            ShowNotice(_historyStore.LastError, InfoBarSeverity.Error);
        }

        EmptyStateText.Visibility = _listItems.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        if (_listItems.Count == 0 && _lifecycle.ActiveHost is not null)
        {
            EmptyStateText.Text = string.IsNullOrWhiteSpace(_historyStore.SearchText)
                ? "No clipboard history yet."
                : $"No matches for \"{_historyStore.SearchText}\".";
        }

        LoadMoreButton.Visibility = _historyStore.HasMore ? Visibility.Visible : Visibility.Collapsed;
        LoadMoreButton.IsEnabled = !_historyStore.IsLoadingMore;
        LoadMoreButton.Content = _historyStore.IsLoadingMore ? "Loading..." : "Load more";
    }

    private void SearchBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        _historyStore.UpdateSearchText(SearchBox.Text);
    }

    private void HistoryListView_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressSelectionChanged)
        {
            return;
        }

        if (HistoryListView.SelectedItem is PasteCardListItem item)
        {
            _historyStore.SelectById(item.Id);
        }
    }

    private void HistoryListView_ItemClick(object sender, ItemClickEventArgs e)
    {
        if (e.ClickedItem is PasteCardListItem item)
        {
            _historyStore.SelectById(item.Id);
            TriggerPaste(item.Id, PasteWriteMode.Default);
        }
    }

    private void RootGrid_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        switch (e.Key)
        {
            case VirtualKey.Down:
                _historyStore.MoveSelection(+1);
                e.Handled = true;
                break;

            case VirtualKey.Up:
                _historyStore.MoveSelection(-1);
                e.Handled = true;
                break;

            case VirtualKey.Escape:
                HidePanel(restorePreviousFocus: true);
                e.Handled = true;
                break;

            case VirtualKey.Enter:
                if (_historyStore.SelectedPasteId is long pasteId)
                {
                    var shiftState = InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Shift);
                    var isShiftDown = (shiftState & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
                    var mode = isShiftDown ? PasteWriteMode.PrimaryOnly : PasteWriteMode.Default;
                    TriggerPaste(pasteId, mode);
                    e.Handled = true;
                }
                break;
        }
    }

    private void TriggerPaste(long pasteId, PasteWriteMode mode)
    {
        var host = _lifecycle.ActiveHost;
        if (host is null)
        {
            ShowNotice("CrossPaste host is not running.", InfoBarSeverity.Warning);
            return;
        }

        _pasteController.PerformPaste(
            pasteId,
            mode,
            host,
            onBeforeFocusRestore: () => HidePanel(restorePreviousFocus: false),
            restoreFocus: RestorePreviousForegroundWindow,
            isTargetForeground: IsPreviousWindowForeground,
            onComplete: OnPasteCompleted);
    }

    private void OnPasteCompleted(PasteDispatchResult result)
    {
        switch (result)
        {
            case PasteDispatchResult.PastedAutomatically:
                NoticeBanner.IsOpen = false;
                break;

            case PasteDispatchResult.CopiedManualPasteRequired:
                ShowNotice("Copied to clipboard — press Ctrl+V to paste.", InfoBarSeverity.Informational);
                break;

            case PasteDispatchResult.Failed failed:
                ShowNotice(failed.Message, InfoBarSeverity.Error);
                break;
        }
    }

    private bool RestorePreviousForegroundWindow()
    {
        if (_previousForegroundHwnd == 0 || !Win32Interop.IsWindow(_previousForegroundHwnd))
        {
            return false;
        }
        return Win32Interop.SetForegroundWindow(_previousForegroundHwnd);
    }

    private bool IsPreviousWindowForeground()
    {
        if (_previousForegroundHwnd == 0)
        {
            return false;
        }
        return Win32Interop.GetForegroundWindow() == _previousForegroundHwnd;
    }

    private void ShowNotice(string message, InfoBarSeverity severity)
    {
        NoticeBanner.Severity = severity;
        NoticeBanner.Message = message;
        NoticeBanner.IsOpen = true;
    }

    private void LoadMoreButton_Click(object sender, RoutedEventArgs e)
    {
        _ = _historyStore.LoadMoreAsync();
    }

    private void HideButton_Click(object sender, RoutedEventArgs e)
    {
        HidePanel(restorePreviousFocus: true);
    }

    private void QuitButton_Click(object sender, RoutedEventArgs e)
    {
        QuitApplication();
    }

    private void QuitApplication()
    {
        if (_isQuitting)
        {
            return;
        }
        _isQuitting = true;

        CleanupPlatformHooks();
        ShutdownHostSynchronously();
        Close();
        Application.Current.Exit();
    }
}
