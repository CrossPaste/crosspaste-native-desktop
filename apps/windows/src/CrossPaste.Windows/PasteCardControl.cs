using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Foundation;
using Windows.System;

namespace CrossPaste.Windows;

internal sealed record PasteCardCallbacks(
    Action<long> OnSelect,
    Action<long> OnDoubleTap,
    Action<long> OnCopy,
    Action<long> OnCut,
    Action<long> OnEdit,
    Action<long> OnOpen,
    Action<long> OnOpenDetail,
    Action<long> OnDelete,
    Action<long?> OnEditingTitleChanged,
    Func<long, string, Task<bool>> OnCommitTitleAsync,
    Func<long, Task<IReadOnlySet<long>>> OnLoadPasteTagsAsync,
    Func<long, long, Task> OnTogglePasteTagAsync,
    Func<Task<IReadOnlyList<ConnectedDeviceViewModel>>> OnLoadConnectedDevicesAsync,
    Func<long, string, Task> OnSyncToDeviceAsync);

/// <summary>
/// 1:1 native WinUI 3 port of Kotlin <c>SidePasteItemView</c> + <c>SidePasteLayoutView</c> +
/// <c>SidePasteTitleView</c> + <c>SidePreviewView</c> + <c>Top9IndexView</c> +
/// <c>DesktopPasteMenuService</c>.
/// </summary>
internal sealed partial class PasteCardControl : UserControl
{
    private readonly Border _cardContainer;
    private readonly Border _selectionOverlay;
    private readonly Grid _rootGrid;
    private readonly Border _headerBorder;
    private readonly TextBlock _titleText;
    private readonly TextBox _titleEditBox;
    private readonly TextBlock _relativeTimeText;
    private readonly ContentPresenter _headerIconHost;
    private readonly ContentPresenter _bodyHost;
    private readonly Border _top9Badge;
    private readonly TextBlock _top9Text;

    private readonly TitleEditCommitter _titleCommitter = new();

    private PasteCardViewModel _card;
    private int _index;
    private SearchWindowMetrics _metrics;
    private ThemePalette _palette;
    private LocaleStore _localeStore;
    private IReadOnlyList<PasteTagViewModel> _allTags;
    private IReadOnlyList<ConnectedDeviceViewModel> _connectedDevices;
    private PasteCardCallbacks _callbacks;

    private bool _isSelected;
    private bool _isHovered;
    private bool _isEditingTitle;
    private bool _showTop9;

    private uint? _extractedHeaderArgb;
    private int _headerIconLoadGeneration;

    private double _appliedCardSize = -1;
    private double _appliedTitleHeight = -1;
    private bool? _appliedThemeIsDark;
    private uint _appliedHeaderBgArgb;
    private string? _appliedDisplayTitle;
    private string? _appliedRelativeTime;
    private int _appliedTop9Index = -1;
    private bool? _appliedTop9Visible;
    private HeaderIconSignature? _appliedHeaderIconSig;
    private BodyContentSignature? _appliedBodySig;
    private BorderVisualState? _appliedBorderState;

    private readonly record struct HeaderIconSignature(
        string? SourceIconPath,
        PasteKind Kind,
        double CardSize,
        double CardTitleHeight,
        bool IsDark);

    private readonly record struct BodyContentSignature(
        bool IsLoading,
        PasteKind Kind,
        string? Preview,
        int? ColorArgb,
        int? RichBackgroundArgb,
        uint? CharCount,
        string? ThumbnailPath,
        string? UrlTitle,
        string? UrlRaw,
        uint? ImageWidth,
        uint? ImageHeight,
        long SizeBytes,
        string? PrimaryFileName,
        string? ExternalFolderName,
        uint? FileCount,
        bool IsDark,
        string LocaleCode,
        ulong LocaleRevision,
        double CardSize);

    private readonly record struct BorderVisualState(bool IsSelected, bool IsHovered, bool IsDark);

    public PasteCardControl(
        PasteCardViewModel card,
        int index,
        SearchWindowMetrics metrics,
        ThemePalette palette,
        LocaleStore localeStore,
        IReadOnlyList<PasteTagViewModel> allTags,
        IReadOnlyList<ConnectedDeviceViewModel> connectedDevices,
        PasteCardCallbacks callbacks)
    {
        _card = card;
        _index = index;
        _metrics = metrics;
        _palette = palette;
        _localeStore = localeStore;
        _allTags = allTags;
        _connectedDevices = connectedDevices;
        _callbacks = callbacks;

        _titleText = new TextBlock
        {
            FontSize = 15,
            FontWeight = FontWeights.Medium,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            IsTextSelectionEnabled = false,
        };
        _titleText.Tapped += TitleText_Tapped;

        _titleEditBox = new TextBox
        {
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Padding = new Thickness(4, 2, 4, 2),
            MinHeight = 26,
            MaxHeight = 28,
            Visibility = Visibility.Collapsed,
        };
        _titleEditBox.KeyDown += TitleEditBox_KeyDown;
        _titleEditBox.LostFocus += TitleEditBox_LostFocus;

        _relativeTimeText = new TextBlock
        {
            FontSize = 12,
            FontWeight = FontWeights.Light,
            Opacity = 0.85,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        };

        var titleColumn = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Spacing = 2,
            Margin = new Thickness(0, 0, 8, 0),
        };
        titleColumn.Children.Add(_titleText);
        titleColumn.Children.Add(_titleEditBox);
        titleColumn.Children.Add(_relativeTimeText);

        _headerIconHost = new ContentPresenter
        {
            VerticalAlignment = VerticalAlignment.Stretch,
            HorizontalAlignment = HorizontalAlignment.Right,
            IsHitTestVisible = false,
        };

        var headerGrid = new Grid
        {
            Padding = new Thickness(16, 0, 0, 0),
            ColumnSpacing = 0,
        };
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(titleColumn, 0);
        Grid.SetColumn(_headerIconHost, 1);
        headerGrid.Children.Add(titleColumn);
        headerGrid.Children.Add(_headerIconHost);

        _headerBorder = new Border
        {
            CornerRadius = new CornerRadius(
                SearchWindowMetrics.CardCornerRadius,
                SearchWindowMetrics.CardCornerRadius,
                0,
                0),
            Child = headerGrid,
        };

        _bodyHost = new ContentPresenter
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        var cardLayout = new Grid();
        cardLayout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(metrics.CardTitleHeight) });
        cardLayout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(_headerBorder, 0);
        Grid.SetRow(_bodyHost, 1);
        cardLayout.Children.Add(_headerBorder);
        cardLayout.Children.Add(_bodyHost);

        _cardContainer = new Border
        {
            CornerRadius = new CornerRadius(SearchWindowMetrics.CardCornerRadius),
            BorderThickness = new Thickness(0),
            Child = cardLayout,
        };

        // Overlay stroke sharing the exact outer CardSize bounds and CardCornerRadius with
        // _cardContainer (matching macOS strokeBorder and Kotlin Modifier.clip + Modifier.border),
        // so the 3 epx selection border sits completely flush with the card's rounded corners.
        _selectionOverlay = new Border
        {
            CornerRadius = new CornerRadius(SearchWindowMetrics.CardCornerRadius),
            BorderThickness = new Thickness(0.5),
            BorderBrush = new SolidColorBrush(Colors.Transparent),
            IsHitTestVisible = false,
        };

        _top9Text = new TextBlock
        {
            FontSize = 11,
            FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush(Colors.White),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _top9Badge = new Border
        {
            Width = 22,
            Height = 16,
            CornerRadius = new CornerRadius(2),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(16, 0, 0, 8),
            Visibility = Visibility.Collapsed,
            IsHitTestVisible = false,
            Child = _top9Text,
        };

        _rootGrid = new Grid();
        _rootGrid.Children.Add(_cardContainer);
        _rootGrid.Children.Add(_selectionOverlay);
        _rootGrid.Children.Add(_top9Badge);

        Content = _rootGrid;

        PointerEntered += (_, _) =>
        {
            _isHovered = true;
            UpdateBorderVisual();
        };
        PointerExited += (_, _) =>
        {
            _isHovered = false;
            UpdateBorderVisual();
        };
        PointerPressed += Card_PointerPressed;
        DoubleTapped += Card_DoubleTapped;

        var flyout = new MenuFlyout();
        flyout.Opening += ContextFlyout_Opening;
        _rootGrid.ContextFlyout = flyout;

        BindData(card, index, metrics, palette, localeStore, allTags, connectedDevices, isSelected: false, showTop9: false, relativeTime: string.Empty, forceRebind: true);
    }

    public long PasteId => _card.Id;

    public void BindData(
        PasteCardViewModel card,
        int index,
        SearchWindowMetrics metrics,
        ThemePalette palette,
        LocaleStore localeStore,
        IReadOnlyList<PasteTagViewModel> allTags,
        IReadOnlyList<ConnectedDeviceViewModel> connectedDevices,
        bool isSelected,
        bool showTop9,
        string relativeTime,
        bool forceRebind = false)
    {
        _card = card;
        _index = index;
        _metrics = metrics;
        _palette = palette;
        _localeStore = localeStore;
        _allTags = allTags;
        _connectedDevices = connectedDevices;
        _isSelected = isSelected;
        _showTop9 = showTop9;

        if (forceRebind || Math.Abs(_appliedCardSize - metrics.CardSize) > 0.01)
        {
            _appliedCardSize = metrics.CardSize;
            Width = metrics.CardSize;
            Height = metrics.CardSize;
            _rootGrid.Width = metrics.CardSize;
            _rootGrid.Height = metrics.CardSize;
        }

        if (forceRebind || Math.Abs(_appliedTitleHeight - metrics.CardTitleHeight) > 0.01)
        {
            _appliedTitleHeight = metrics.CardTitleHeight;
            if (_cardContainer.Child is Grid layout && layout.RowDefinitions.Count > 0)
            {
                layout.RowDefinitions[0].Height = new GridLength(metrics.CardTitleHeight);
            }
            _headerIconHost.Height = metrics.CardTitleHeight;
        }

        if (forceRebind || _appliedThemeIsDark != palette.IsDark)
        {
            _appliedThemeIsDark = palette.IsDark;
            _cardContainer.Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground);
            _top9Badge.Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.ImportantColor);
        }

        var displayTitle = GetDisplayTitle();
        if (forceRebind || !string.Equals(_appliedDisplayTitle, displayTitle, StringComparison.Ordinal))
        {
            _appliedDisplayTitle = displayTitle;
            _titleText.Text = displayTitle;
            ToolTipService.SetToolTip(_titleText, displayTitle);
        }

        if (forceRebind || !string.Equals(_appliedRelativeTime, relativeTime, StringComparison.Ordinal))
        {
            _appliedRelativeTime = relativeTime;
            _relativeTimeText.Text = relativeTime;
        }

        var headerIconSig = new HeaderIconSignature(
            card.SourceIconPath,
            card.Kind,
            metrics.CardSize,
            metrics.CardTitleHeight,
            palette.IsDark);

        if (forceRebind || _appliedHeaderIconSig != headerIconSig)
        {
            _appliedHeaderIconSig = headerIconSig;
            UpdateHeaderIconAndExtractedColor(card, palette, metrics);
        }
        else
        {
            ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(card, palette));
        }

        var localeSnap = localeStore.Snapshot;
        var bodySig = new BodyContentSignature(
            card.IsLoading,
            card.Kind,
            card.Preview,
            card.ColorArgb,
            card.RichBackgroundArgb,
            card.CharCount,
            card.ThumbnailPath,
            card.UrlTitle,
            card.UrlRaw,
            card.ImageWidth,
            card.ImageHeight,
            card.SizeBytes,
            card.PrimaryFileName,
            card.ExternalFolderName,
            card.FileCount,
            palette.IsDark,
            localeSnap.Locale,
            localeSnap.Revision,
            metrics.CardSize);

        if (forceRebind || _appliedBodySig != bodySig)
        {
            _appliedBodySig = bodySig;
            _bodyHost.Content = BuildContentArea(card, palette, localeStore, metrics);
        }

        if (forceRebind || _appliedTop9Index != index)
        {
            _appliedTop9Index = index;
            _top9Text.Text = $"#{index + 1}";
        }

        var top9Visible = showTop9 && index < 9;
        if (forceRebind || _appliedTop9Visible != top9Visible)
        {
            _appliedTop9Visible = top9Visible;
            _top9Badge.Visibility = top9Visible ? Visibility.Visible : Visibility.Collapsed;
        }

        UpdateBorderVisual(forceRebind);
    }

    public void UpdateRelativeTime(string relativeTime)
    {
        if (!string.Equals(_appliedRelativeTime, relativeTime, StringComparison.Ordinal))
        {
            _appliedRelativeTime = relativeTime;
            _relativeTimeText.Text = relativeTime;
        }
    }

    public void UpdateSelectionAndBadges(bool isSelected, bool showTop9)
    {
        _isSelected = isSelected;
        _showTop9 = showTop9;
        var top9Visible = _showTop9 && _index < 9;
        if (_appliedTop9Visible != top9Visible)
        {
            _appliedTop9Visible = top9Visible;
            _top9Badge.Visibility = top9Visible ? Visibility.Visible : Visibility.Collapsed;
        }
        UpdateBorderVisual(force: false);
    }

    private string GetDisplayTitle() =>
        string.IsNullOrWhiteSpace(_card.Title)
            ? _localeStore.PasteKindTitle(_card.Kind)
            : _card.Title!;

    private uint ResolveEffectiveHeaderBackgroundArgb(PasteCardViewModel card, ThemePalette palette)
    {
        if (!string.IsNullOrWhiteSpace(card.SourceIconPath))
        {
            if (CardImageCache.TryGetExtractedHeaderColor(card.SourceIconPath, out var cached) && cached.HasValue)
            {
                return cached.Value;
            }
            if (_extractedHeaderArgb.HasValue)
            {
                return _extractedHeaderArgb.Value;
            }
        }

        return ThemePaletteHelper.HeaderBackgroundArgb(palette, card.Kind);
    }

    private void ApplyHeaderColors(uint headerBgArgb, bool force = false)
    {
        if (!force && _appliedHeaderBgArgb == headerBgArgb)
        {
            return;
        }

        _appliedHeaderBgArgb = headerBgArgb;
        var headerFgArgb = SearchWindowMetrics.BestTextColorArgb(headerBgArgb);
        _headerBorder.Background = ThemeBrushHelper.BrushFromArgb(headerBgArgb);
        var fgBrush = ThemeBrushHelper.BrushFromArgb(headerFgArgb);
        _titleText.Foreground = fgBrush;
        _relativeTimeText.Foreground = fgBrush;
    }

    private void UpdateBorderVisual(bool force = false)
    {
        var nextState = new BorderVisualState(_isSelected, _isHovered, _palette.IsDark);
        if (!force && _appliedBorderState == nextState)
        {
            return;
        }

        _appliedBorderState = nextState;
        if (_isSelected)
        {
            _selectionOverlay.BorderThickness = new Thickness(SearchWindowMetrics.SelectionBorderWidth);
            _selectionOverlay.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.ImportantColor);
        }
        else
        {
            _selectionOverlay.BorderThickness = new Thickness(0.5);
            _selectionOverlay.BorderBrush = _isHovered
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Outline, 0.55)
                : ThemeBrushHelper.BrushFromArgb(_palette.Ui.LightBorderColor);
        }
    }

    private void Card_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        var props = e.GetCurrentPoint(_rootGrid).Properties;
        if (props.IsLeftButtonPressed || props.IsRightButtonPressed)
        {
            _callbacks.OnSelect(_card.Id);
        }
    }

    private void Card_DoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        if (_isEditingTitle)
        {
            return;
        }
        e.Handled = true;
        _callbacks.OnDoubleTap(_card.Id);
    }

    private void TitleText_Tapped(object sender, TappedRoutedEventArgs e)
    {
        e.Handled = true;
        BeginInlineTitleEdit();
    }

    private void BeginInlineTitleEdit()
    {
        if (_isEditingTitle)
        {
            return;
        }

        _isEditingTitle = true;
        _callbacks.OnEditingTitleChanged(_card.Id);
        _titleCommitter.Reset();
        _titleEditBox.Text = GetDisplayTitle();
        _titleText.Visibility = Visibility.Collapsed;
        _titleEditBox.Visibility = Visibility.Visible;
        _titleEditBox.Focus(FocusState.Programmatic);
        _titleEditBox.SelectAll();
    }

    private void TitleEditBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter)
        {
            e.Handled = true;
            _ = CommitInlineTitleEditAsync();
        }
        else if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            CancelInlineTitleEdit();
        }
    }

    internal void CommitInlineTitleEditIfActive()
    {
        if (_isEditingTitle)
        {
            _ = CommitInlineTitleEditAsync();
        }
    }

    private void TitleEditBox_LostFocus(object sender, RoutedEventArgs e)
    {
        CommitInlineTitleEditIfActive();
    }

    private async Task CommitInlineTitleEditAsync()
    {
        var original = GetDisplayTitle();
        await _titleCommitter.CommitAsync(
            text: _titleEditBox.Text,
            originalTitle: original,
            updateNameAsync: newTitle => _callbacks.OnCommitTitleAsync(_card.Id, newTitle),
            onRevert: CancelInlineTitleEdit,
            onSaved: savedTitle =>
            {
                _titleText.Text = savedTitle;
                ToolTipService.SetToolTip(_titleText, savedTitle);
                EndInlineTitleEdit();
            },
            onFailure: CancelInlineTitleEdit);
    }

    private void CancelInlineTitleEdit()
    {
        _titleEditBox.Text = GetDisplayTitle();
        EndInlineTitleEdit();
    }

    private void EndInlineTitleEdit()
    {
        _isEditingTitle = false;
        _callbacks.OnEditingTitleChanged(null);
        _titleEditBox.Visibility = Visibility.Collapsed;
        _titleText.Visibility = Visibility.Visible;
    }

    private async void ContextFlyout_Opening(object? sender, object e)
    {
        if (sender is not MenuFlyout flyout)
        {
            return;
        }

        _callbacks.OnSelect(_card.Id);
        var tagsTask = _callbacks.OnLoadPasteTagsAsync(_card.Id);
        var devicesTask = _callbacks.OnLoadConnectedDevicesAsync();
        await Task.WhenAll(tagsTask, devicesTask);
        _connectedDevices = devicesTask.Result;
        RebuildContextMenu(flyout, tagsTask.Result, _connectedDevices);
    }

    private void RebuildContextMenu(
        MenuFlyout flyout,
        IReadOnlySet<long> linkedTags,
        IReadOnlyList<ConnectedDeviceViewModel> connectedDevices)
    {
        flyout.Items.Clear();

        // 1. Primary actions ordered identically to Kotlin DesktopPasteMenuService
        AddMenuItem(flyout, _localeStore.T("copy"), () => _callbacks.OnCopy(_card.Id));

        if (!_card.IsLoading)
        {
            if (_card.Kind is PasteKind.Text or PasteKind.Html)
            {
                AddMenuItem(flyout, _localeStore.T("edit"), () => _callbacks.OnEdit(_card.Id));
            }

            if (_card.Kind is PasteKind.Image or PasteKind.File && !_card.IsRefFiles)
            {
                AddMenuItem(flyout, _localeStore.T("cut"), () => _callbacks.OnCut(_card.Id));
            }

            if (_card.Kind is PasteKind.Url or PasteKind.File)
            {
                AddMenuItem(flyout, _localeStore.T("open"), () => _callbacks.OnOpen(_card.Id));
            }

            AddMenuItem(flyout, _localeStore.T("quick_preview"), () => _callbacks.OnOpenDetail(_card.Id));
        }

        // 2. Tags submenu
        if (!_card.IsLoading)
        {
            var tagsSub = new MenuFlyoutSubItem { Text = _localeStore.T("tags") };
            if (_allTags.Count == 0)
            {
                tagsSub.Items.Add(new MenuFlyoutItem { Text = _localeStore.T("no_tags"), IsEnabled = false });
            }
            else
            {
                var tagItemStyle = Application.Current.Resources["CrossPasteTagToggleMenuFlyoutItemStyle"] as Style;
                foreach (var tag in _allTags)
                {
                    var capturedTagId = tag.Id;
                    var dotIcon = new PathIcon
                    {
                        Width = 14,
                        Height = 14,
                        Data = new EllipseGeometry
                        {
                            Center = new Point(7, 7),
                            RadiusX = 4.5,
                            RadiusY = 4.5,
                        },
                        Foreground = ThemeBrushHelper.BrushFromArgb(unchecked((uint)tag.Color)),
                    };
                    var toggleItem = new ToggleMenuFlyoutItem
                    {
                        Style = tagItemStyle,
                        Text = tag.Name,
                        IsChecked = linkedTags.Contains(capturedTagId),
                        Icon = dotIcon,
                    };
                    toggleItem.Click += (_, _) => _ = _callbacks.OnTogglePasteTagAsync(_card.Id, capturedTagId);
                    tagsSub.Items.Add(toggleItem);
                }
            }
            flyout.Items.Add(tagsSub);

            // 3. Sync to submenu
            var syncSub = new MenuFlyoutSubItem { Text = _localeStore.T("sync_to") };
            if (connectedDevices.Count == 0)
            {
                syncSub.Items.Add(new MenuFlyoutItem { Text = _localeStore.T("no_connected_devices"), IsEnabled = false });
            }
            else
            {
                foreach (var device in connectedDevices)
                {
                    var capturedDeviceId = device.AppInstanceId;
                    var devItem = new MenuFlyoutItem { Text = device.DisplayName };
                    devItem.Click += (_, _) => _ = _callbacks.OnSyncToDeviceAsync(_card.Id, capturedDeviceId);
                    syncSub.Items.Add(devItem);
                }
            }
            flyout.Items.Add(syncSub);
        }

        flyout.Items.Add(new MenuFlyoutSeparator());
        AddMenuItem(flyout, _localeStore.T("delete"), () => _callbacks.OnDelete(_card.Id));
    }

    private static void AddMenuItem(MenuFlyout flyout, string text, Action onClick)
    {
        var item = new MenuFlyoutItem { Text = text };
        item.Click += (_, _) => onClick();
        flyout.Items.Add(item);
    }

    private void UpdateHeaderIconAndExtractedColor(
        PasteCardViewModel card,
        ThemePalette palette,
        SearchWindowMetrics metrics)
    {
        var generation = ++_headerIconLoadGeneration;
        var iconPath = card.SourceIconPath;

        if (string.IsNullOrWhiteSpace(iconPath))
        {
            _extractedHeaderArgb = null;
            ApplyHeaderColors(ThemePaletteHelper.HeaderBackgroundArgb(palette, card.Kind), force: true);
            _headerIconHost.Content = BuildDefaultSideTypeIcon(card.Kind, palette, metrics);
            return;
        }

        var dpiScale = XamlRoot?.RasterizationScale is double scale and > 0 ? scale : 2.0;
        var sizePx = Math.Max((int)Math.Round(metrics.CardTitleHeight * dpiScale), 1);
        var requestSizePx = SourceIconCropper.SideCardRequestSize(sizePx);

        if (CardImageCache.TryGetSideSourceIcon(iconPath, requestSizePx, out var cachedEntry))
        {
            if (cachedEntry is not null)
            {
                _extractedHeaderArgb = cachedEntry.ExtractedHeaderArgb;
                ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(card, palette), force: true);
                _headerIconHost.Content = BuildCroppedSourceIcon(cachedEntry, metrics);
            }
            else
            {
                _extractedHeaderArgb = null;
                ApplyHeaderColors(ThemePaletteHelper.HeaderBackgroundArgb(palette, card.Kind), force: true);
                _headerIconHost.Content = BuildDefaultSideTypeIcon(card.Kind, palette, metrics);
            }
            return;
        }

        // Render default type icon immediately as placeholder while the cropped source icon decodes asynchronously.
        _extractedHeaderArgb = CardImageCache.TryGetExtractedHeaderColor(iconPath, out var cachedColor)
            ? cachedColor
            : null;
        ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(card, palette), force: true);
        _headerIconHost.Content = BuildDefaultSideTypeIcon(card.Kind, palette, metrics);

        if (DispatcherQueue is null)
        {
            return;
        }

        _ = LoadSourceIconAsync(iconPath, requestSizePx, generation, metrics);
    }

    private async Task LoadSourceIconAsync(
        string iconPath,
        int requestSizePx,
        int generation,
        SearchWindowMetrics metrics)
    {
        var entry = await CardImageCache.LoadSideSourceIconAsync(iconPath, requestSizePx, DispatcherQueue);
        if (generation != _headerIconLoadGeneration
            || !string.Equals(_card.SourceIconPath, iconPath, StringComparison.Ordinal))
        {
            return;
        }

        if (entry is not null)
        {
            _extractedHeaderArgb = entry.ExtractedHeaderArgb;
            ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(_card, _palette));
            _headerIconHost.Content = BuildCroppedSourceIcon(entry, metrics);
        }
    }

    private static UIElement BuildCroppedSourceIcon(SideSourceIconEntry entry, SearchWindowMetrics metrics)
    {
        var maxIconWidth = Math.Max(36.0, metrics.CardSize * SearchWindowMetrics.MaxSideIconWidthRatio);
        var (displayWidth, displayHeight) = SourceIconCropper.SideCardDisplaySize(
            entry.Width,
            entry.Height,
            metrics.CardTitleHeight,
            maxIconWidth);

        return new Image
        {
            Source = entry.Bitmap,
            Width = displayWidth,
            Height = displayHeight,
            Stretch = Stretch.Fill,
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0),
        };
    }

    private static UIElement BuildDefaultSideTypeIcon(PasteKind kind, ThemePalette palette, SearchWindowMetrics metrics)
    {
        // 1:1 port of Kotlin SideDefaultPasteTypeIcon.kt:
        // full title-bar height, 6 epx left corners, opaque bgColor, 8 epx horizontal padding,
        // and 48 epx (clamped to title height) Material Symbols icon.
        var iconColors = ThemePaletteHelper.DefaultTypeIconColors(palette, kind);
        var iconSize = Math.Min(SearchWindowMetrics.DefaultSideIconSize, metrics.CardTitleHeight);
        return new Border
        {
            Height = metrics.CardTitleHeight,
            VerticalAlignment = VerticalAlignment.Stretch,
            CornerRadius = new CornerRadius(
                SearchWindowMetrics.DefaultSideIconCornerRadius, 0,
                0, SearchWindowMetrics.DefaultSideIconCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(iconColors.BgColor),
            Padding = new Thickness(
                SearchWindowMetrics.DefaultSideIconHorizontalPadding, 0,
                SearchWindowMetrics.DefaultSideIconHorizontalPadding, 0),
            Child = new CrossPasteIconView
            {
                Icon = ThemeBrushHelper.IconForKind(kind),
                IconSize = iconSize,
                Foreground = ThemeBrushHelper.BrushFromArgb(iconColors.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
    }

    private static UIElement BuildContentArea(
        PasteCardViewModel card,
        ThemePalette palette,
        LocaleStore localeStore,
        SearchWindowMetrics metrics)
    {
        if (card.IsLoading)
        {
            return new ProgressRing
            {
                IsActive = true,
                Width = 28,
                Height = 28,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            };
        }

        return card.Kind switch
        {
            PasteKind.Color => BuildColorPreview(card),
            PasteKind.Url => BuildUrlPreview(card, palette),
            PasteKind.Image => BuildImagePreview(card, palette),
            PasteKind.File => BuildFilePreview(card, palette, localeStore),
            PasteKind.Html or PasteKind.Rtf => BuildTextLikePreview(card, palette, localeStore, card.RichBackgroundArgb),
            _ => BuildTextLikePreview(card, palette, localeStore, backgroundOverrideArgb: null),
        };
    }

    private static UIElement BuildColorPreview(PasteCardViewModel card)
    {
        var argb = card.ColorArgb ?? unchecked((int)0xFF88_8888);
        var bgUint = unchecked((uint)argb);
        var fgUint = SearchWindowMetrics.BestTextColorArgb(bgUint);
        var hex = ColorFormatting.ToHexString(argb);

        return new Grid
        {
            Background = ThemeBrushHelper.BrushFromArgb(bgUint),
            Children =
            {
                new TextBlock
                {
                    Text = hex,
                    FontSize = 22,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(fgUint),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                }
            }
        };
    }

    private static UIElement BuildTextLikePreview(
        PasteCardViewModel card,
        ThemePalette palette,
        LocaleStore localeStore,
        int? backgroundOverrideArgb)
    {
        var bgUint = backgroundOverrideArgb.HasValue
            ? unchecked((uint)backgroundOverrideArgb.Value)
            : palette.Ui.PasteBackground;
        var fgUint = backgroundOverrideArgb.HasValue
            ? SearchWindowMetrics.BestTextColorArgb(bgUint)
            : palette.Scheme.OnSurface;

        var container = new Grid
        {
            Background = ThemeBrushHelper.BrushFromArgb(bgUint),
        };

        var previewText = new TextBlock
        {
            Text = card.Preview ?? string.Empty,
            Margin = new Thickness(12, 10, 12, 28),
            FontSize = 13,
            LineHeight = 18,
            TextWrapping = TextWrapping.Wrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 9,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgUint),
        };
        container.Children.Add(previewText);

        if (card.CharCount is uint charCount)
        {
            var gradient = new LinearGradientBrush
            {
                StartPoint = new Point(0.5, 0.0),
                EndPoint = new Point(0.5, 1.0),
            };
            gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(bgUint, 0.0), Offset = 0.0 });
            gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(bgUint, 0.92), Offset = 0.65 });
            gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(bgUint, 1.0), Offset = 1.0 });

            var bottomOverlay = new Border
            {
                Height = 34,
                VerticalAlignment = VerticalAlignment.Bottom,
                Background = gradient,
                Padding = new Thickness(12, 0, 12, 6),
                Child = new TextBlock
                {
                    Text = localeStore.T("character_count", ("count", charCount.ToString())),
                    FontSize = 11,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.MutedText),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    TextAlignment = TextAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Bottom,
                }
            };
            container.Children.Add(bottomOverlay);
        }

        return container;
    }

    private static UIElement BuildUrlPreview(PasteCardViewModel card, ThemePalette palette)
    {
        var grid = new Grid();

        if (!string.IsNullOrWhiteSpace(card.ThumbnailPath)
            && CardImageCache.GetOrCreateThumbnail(card.ThumbnailPath, decodePixelWidth: 500) is { } bitmap)
        {
            grid.Children.Add(new Image
            {
                Source = bitmap,
                Stretch = Stretch.UniformToFill,
                Margin = new Thickness(0, 0, 0, SearchWindowMetrics.BottomBarHeight),
            });
        }
        else
        {
            grid.Children.Add(BuildCenteredIconFallback(CrossPasteIcon.Link, palette, bottomMargin: SearchWindowMetrics.BottomBarHeight));
        }

        var barStack = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Spacing = 2,
        };
        if (!string.IsNullOrWhiteSpace(card.UrlTitle))
        {
            barStack.Children.Add(new TextBlock
            {
                Text = card.UrlTitle,
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
            });
        }
        barStack.Children.Add(new TextBlock
        {
            Text = card.UrlRaw ?? card.Preview,
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.MutedText),
            MaxLines = string.IsNullOrWhiteSpace(card.UrlTitle) ? 2 : 1,
            TextWrapping = TextWrapping.Wrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });

        grid.Children.Add(new Border
        {
            Height = SearchWindowMetrics.BottomBarHeight,
            VerticalAlignment = VerticalAlignment.Bottom,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.TopBackground),
            Padding = new Thickness(8, 6, 8, 6),
            Child = barStack,
        });

        return grid;
    }

    private static UIElement BuildImagePreview(PasteCardViewModel card, ThemePalette palette)
    {
        var grid = new Grid();

        if (!string.IsNullOrWhiteSpace(card.ThumbnailPath))
        {
            if (CardImageCache.GetOrCreateThumbnail(card.ThumbnailPath, decodePixelWidth: 500) is { } bitmap)
            {
                grid.Children.Add(new Image
                {
                    Source = bitmap,
                    Stretch = Stretch.Uniform,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                });
            }
            else
            {
                grid.Children.Add(BuildCenteredIconFallback(CrossPasteIcon.BrokenImage, palette, bottomMargin: 0));
            }
        }
        else
        {
            grid.Children.Add(BuildCenteredIconFallback(CrossPasteIcon.Image, palette, bottomMargin: 0));
        }

        var metaParts = new List<string>(2);
        if (card.ImageWidth is uint w && card.ImageHeight is uint h && w > 0 && h > 0)
        {
            metaParts.Add($"{w} × {h}");
        }
        if (card.SizeBytes > 0)
        {
            metaParts.Add(SearchWindowMetrics.FormatFileSize(card.SizeBytes));
        }

        if (metaParts.Count > 0)
        {
            grid.Children.Add(new Border
            {
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Bottom,
                Margin = new Thickness(0, 0, 8, 8),
                Padding = new Thickness(6, 2, 6, 2),
                CornerRadius = new CornerRadius(4),
                Background = ThemeBrushHelper.BrushFromArgb(0xB800_0000u),
                Child = new TextBlock
                {
                    Text = string.Join(" · ", metaParts),
                    FontSize = 10,
                    Foreground = new SolidColorBrush(Colors.White),
                }
            });
        }

        return grid;
    }

    private static UIElement BuildFilePreview(PasteCardViewModel card, ThemePalette palette, LocaleStore localeStore)
    {
        var grid = new Grid();

        var iconContainer = new Grid
        {
            Margin = new Thickness(0, 0, 0, SearchWindowMetrics.BottomBarHeight),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        iconContainer.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Docs,
            IconSize = 48,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
        });

        if (card.FileCount is uint count && count > 1)
        {
            iconContainer.Children.Add(new Border
            {
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(0, -4, -10, 0),
                Padding = new Thickness(5, 1, 5, 1),
                CornerRadius = new CornerRadius(9),
                Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                Child = new TextBlock
                {
                    Text = count.ToString(),
                    FontSize = 11,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimary),
                }
            });
        }

        grid.Children.Add(iconContainer);

        var primaryLabel = !string.IsNullOrWhiteSpace(card.PrimaryFileName)
            ? card.PrimaryFileName
            : (card.FileCount is uint fc && fc > 1 ? $"{fc} files" : card.Preview);

        var barStack = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Spacing = 2,
        };
        barStack.Children.Add(new TextBlock
        {
            Text = primaryLabel ?? string.Empty,
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
            MaxLines = string.IsNullOrWhiteSpace(card.ExternalFolderName) ? 2 : 1,
            TextWrapping = TextWrapping.Wrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });
        if (!string.IsNullOrWhiteSpace(card.ExternalFolderName))
        {
            barStack.Children.Add(new TextBlock
            {
                Text = localeStore.T("in_folder", ("folder", card.ExternalFolderName)),
                FontSize = 11,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.MutedText),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
            });
        }

        grid.Children.Add(new Border
        {
            Height = SearchWindowMetrics.BottomBarHeight,
            VerticalAlignment = VerticalAlignment.Bottom,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.TopBackground),
            Padding = new Thickness(8, 6, 8, 6),
            Child = barStack,
        });

        return grid;
    }

    private static UIElement BuildCenteredIconFallback(CrossPasteIcon icon, ThemePalette palette, double bottomMargin) =>
        new Grid
        {
            Margin = new Thickness(0, 0, 0, bottomMargin),
            Children =
            {
                new CrossPasteIconView
                {
                    Icon = icon,
                    IconSize = 42,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.MutedText),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                }
            }
        };
}
