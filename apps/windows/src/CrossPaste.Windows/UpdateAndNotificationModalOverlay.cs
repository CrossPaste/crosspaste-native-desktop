using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Modal overlay mounted inside <see cref="CrossPasteMainWindow"/> for:
/// <list type="bullet">
///   <item><description>Notification Center "Clear all" confirmation (<c>NotificationCenterContentView.kt</c>)</description></item>
///   <item><description>Update Available dialog (<c>UpdateAvailableDialog.kt</c> / macOS <c>UpdateAvailableModalOverlay</c>)</description></item>
/// </list>
/// </summary>
internal sealed partial class UpdateAndNotificationModalOverlay : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly NotificationStore _notificationStore;
    private readonly UpdateCheckStore _updateStore;

    private ThemePalette _palette;
    private string? _fontUri;
    private bool _showClearNotificationsConfirm;
    private bool _wasOpen;
    private bool _detached;
    private Control? _primaryFocusTarget;

    public UpdateAndNotificationModalOverlay(
        LocaleStore localeStore,
        NotificationStore notificationStore,
        UpdateCheckStore updateStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _notificationStore = notificationStore;
        _updateStore = updateStore;
        _palette = palette;
        _fontUri = fontUri;

        Visibility = Visibility.Collapsed;
        IsHitTestVisible = false;
        PreviewKeyDown += OnOverlayPreviewKeyDown;

        _updateStore.StateChanged += OnUpdateStateChanged;
        Refresh();
    }

    public event Action<bool>? ModalOpenChanged;

    public bool IsModalOpen =>
        _showClearNotificationsConfirm
        || (_updateStore.ShowUpdateDialog && _updateStore.LatestEvaluation is { HasUpdate: true });

    public void ShowClearNotificationsConfirm()
    {
        if (_detached)
        {
            return;
        }

        _showClearNotificationsConfirm = true;
        Refresh();
    }

    public void DismissClearNotificationsConfirm()
    {
        if (_showClearNotificationsConfirm)
        {
            _showClearNotificationsConfirm = false;
            Refresh();
        }
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        _palette = palette;
        _fontUri = fontUri;
        if (IsModalOpen)
        {
            Refresh();
        }
    }

    public void FocusActiveModal()
    {
        if (_primaryFocusTarget is not null && _primaryFocusTarget.IsEnabled)
        {
            _ = _primaryFocusTarget.Focus(FocusState.Programmatic);
        }
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        Children.Clear();
        _primaryFocusTarget = null;

        var isOpen = IsModalOpen;
        Visibility = isOpen ? Visibility.Visible : Visibility.Collapsed;
        IsHitTestVisible = isOpen;

        if (isOpen)
        {
            var scrim = new Border
            {
                Background = new SolidColorBrush(Colors.Black)
                {
                    Opacity = _palette.IsDark ? 0.45 : 0.25,
                },
            };
            scrim.Tapped += (_, _) => DismissActiveModal();
            Children.Add(scrim);

            if (_showClearNotificationsConfirm)
            {
                Children.Add(BuildClearNotificationsCard());
            }
            else if (_updateStore.LatestEvaluation is { HasUpdate: true } eval)
            {
                Children.Add(BuildUpdateAvailableCard(eval));
            }
        }

        if (isOpen != _wasOpen)
        {
            _wasOpen = isOpen;
            ModalOpenChanged?.Invoke(isOpen);
        }

        if (isOpen)
        {
            DispatcherQueue.TryEnqueue(FocusActiveModal);
        }
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _updateStore.StateChanged -= OnUpdateStateChanged;
        PreviewKeyDown -= OnOverlayPreviewKeyDown;
    }

    private void OnUpdateStateChanged()
    {
        Refresh();
    }

    private void DismissActiveModal()
    {
        if (_showClearNotificationsConfirm)
        {
            DismissClearNotificationsConfirm();
        }
        else if (_updateStore.ShowUpdateDialog)
        {
            _updateStore.DismissDialog();
        }
    }

    private void OnOverlayPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape && IsModalOpen)
        {
            e.Handled = true;
            DismissActiveModal();
        }
    }

    private Border BuildClearNotificationsCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
        };

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("notification_center_clear_all"),
            FontFamily = fontFamily,
            FontSize = 17,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("notification_center_clear_confirm"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        var cancelBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            DismissClearNotificationsConfirm);

        var confirmBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("notification_center_clear_all"),
            CrossPasteDialogButtonType.Error,
            () =>
            {
                DismissClearNotificationsConfirm();
                _notificationStore.ClearSavedNotifications();
            });

        _primaryFocusTarget = cancelBtn.Button;

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(cancelBtn.Button);
        actions.Children.Add(confirmBtn.Button);
        stack.Children.Add(actions);

        return DialogComponents.CreateModalCard(_palette, stack, width: 340);
    }

    private Border BuildUpdateAvailableCard(UpdateCheckEvaluation eval)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
        };

        stack.Children.Add(new TextBlock
        {
            Text = $"{_localeStore.T("update_available")} v{eval.LatestVersion}",
            FontFamily = fontFamily,
            FontSize = 18,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("update_available_dialog_desc"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        var laterBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("later"),
            CrossPasteDialogButtonType.Text,
            () => _updateStore.DismissDialog());

        var downloadBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("update_download"),
            CrossPasteDialogButtonType.Filled,
            () => _updateStore.OpenReleasePage());

        _primaryFocusTarget = downloadBtn.Button;

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(laterBtn.Button);
        actions.Children.Add(downloadBtn.Button);
        stack.Children.Add(actions);

        return DialogComponents.CreateModalCard(_palette, stack, width: 360);
    }
}
