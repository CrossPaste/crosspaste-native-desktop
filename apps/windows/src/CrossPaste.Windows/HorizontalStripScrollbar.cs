using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.UI.ViewManagement;

namespace CrossPaste.Windows;

/// <summary>
/// Bottom-docked overlay horizontal scrollbar sitting inside the 16 epx bottom padding strip
/// below the square paste cards, matching macOS <c>HorizontalStripScrollbar.swift</c> and Kotlin
/// <c>SidePasteboardContentView.kt</c>. Hidden at rest, fades in during scrolling or hover/drag,
/// and supports track click and thumb dragging.
/// </summary>
public sealed partial class HorizontalStripScrollbar : Grid
{
    private const double IdleThumbOpacity = 0.36;
    private const double ActiveThumbOpacity = 0.62;
    private static readonly TimeSpan AutoHideDelay = TimeSpan.FromSeconds(1);

    private readonly Border _thumbBorder;
    private readonly DispatcherTimer _hideTimer;

    private ScrollViewer? _scrollViewer;
    private FrameworkElement? _contentElement;
    private ThemePalette? _palette;
    private UISettings? _uiSettings;

    private HorizontalScrollbarMetrics _lastMetrics;
    private double _lastTrackWidth;
    private double _lastContentOffsetX;
    private bool _autoHideScrollBars = true;
    private bool _hasReceivedInitialMetrics;
    private bool _isScrollbarVisible;
    private bool _isHovered;
    private bool _isDragging;
    private double _dragStartPointerX;
    private double _dragStartThumbOffset;
    private uint? _capturedPointerId;

    public HorizontalStripScrollbar()
    {
        Height = HorizontalScrollbarMetrics.HitAreaHeight;
        VerticalAlignment = VerticalAlignment.Bottom;
        HorizontalAlignment = HorizontalAlignment.Stretch;
        Background = new SolidColorBrush(Colors.Transparent);
        IsHitTestVisible = false;

        _thumbBorder = new Border
        {
            Height = HorizontalScrollbarMetrics.Thickness,
            CornerRadius = new CornerRadius(HorizontalScrollbarMetrics.CornerRadius),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Bottom,
            Opacity = 0.0,
            IsHitTestVisible = false,
            OpacityTransition = new ScalarTransition
            {
                Duration = TimeSpan.FromMilliseconds(180),
            },
        };
        Children.Add(_thumbBorder);

        _hideTimer = new DispatcherTimer { Interval = AutoHideDelay };
        _hideTimer.Tick += HideTimer_Tick;

        SizeChanged += (_, _) => SyncFromScrollViewer(revealIfOffsetChanged: false);
        PointerEntered += OnPointerEntered;
        PointerExited += OnPointerExited;
        PointerPressed += OnPointerPressed;
        PointerMoved += OnPointerMoved;
        PointerReleased += OnPointerReleased;
        PointerCaptureLost += OnPointerCaptureLost;
        PointerCanceled += OnPointerCaptureLost;
    }

    public void Attach(ScrollViewer scrollViewer, FrameworkElement? contentElement = null)
    {
        if (ReferenceEquals(_scrollViewer, scrollViewer) && ReferenceEquals(_contentElement, contentElement))
        {
            SyncFromScrollViewer(revealIfOffsetChanged: false);
            return;
        }

        Detach();
        _scrollViewer = scrollViewer;
        _contentElement = contentElement;
        _scrollViewer.ViewChanged += ScrollViewer_ViewChanged;
        _scrollViewer.SizeChanged += ScrollViewer_SizeChanged;
        if (_contentElement is not null)
        {
            _contentElement.SizeChanged += ContentElement_SizeChanged;
        }

        SubscribeSystemScrollbarPreference();
        ResetVisibility();
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }

    public void Detach()
    {
        _hideTimer.Stop();
        UnsubscribeSystemScrollbarPreference();
        if (_scrollViewer is not null)
        {
            _scrollViewer.ViewChanged -= ScrollViewer_ViewChanged;
            _scrollViewer.SizeChanged -= ScrollViewer_SizeChanged;
            _scrollViewer = null;
        }
        if (_contentElement is not null)
        {
            _contentElement.SizeChanged -= ContentElement_SizeChanged;
            _contentElement = null;
        }
    }

    public void UpdateTheme(ThemePalette palette)
    {
        _palette = palette;
        UpdateThumbVisuals();
    }

    public void ResetVisibility()
    {
        _hideTimer.Stop();
        _hasReceivedInitialMetrics = false;
        _lastContentOffsetX = 0.0;
        _isScrollbarVisible = false;
        _isHovered = false;
        _isDragging = false;
        _capturedPointerId = null;
        UpdateThumbVisuals();
    }

    public void NotifyUserScrolled()
    {
        SyncFromScrollViewer(revealIfOffsetChanged: true);
        if (_lastMetrics.IsScrollable)
        {
            RevealTemporarily();
        }
    }

    public void SyncFromScrollViewer(bool revealIfOffsetChanged = true)
    {
        if (_scrollViewer is null)
        {
            return;
        }

        var contentOffsetX = Math.Max(0.0, _scrollViewer.HorizontalOffset);
        var viewportWidth = _scrollViewer.ViewportWidth;
        var contentWidth = _scrollViewer.ExtentWidth;
        var trackWidth = Math.Max(0.0, ActualWidth - HorizontalScrollbarMetrics.HorizontalInset * 2.0);
        if (trackWidth <= 0.0 && viewportWidth > 0.0)
        {
            trackWidth = Math.Max(0.0, viewportWidth - HorizontalScrollbarMetrics.HorizontalInset * 2.0);
        }

        var offsetChanged = _hasReceivedInitialMetrics && Math.Abs(contentOffsetX - _lastContentOffsetX) > 0.5;
        _lastContentOffsetX = contentOffsetX;
        if (!_hasReceivedInitialMetrics && viewportWidth > 0.0)
        {
            _hasReceivedInitialMetrics = true;
        }

        _lastTrackWidth = trackWidth;
        _lastMetrics = HorizontalScrollbarMetrics.Calculate(
            contentOffsetX: contentOffsetX,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth,
            trackWidth: trackWidth);

        if (!_lastMetrics.IsScrollable)
        {
            _hideTimer.Stop();
            _isScrollbarVisible = false;
            _isDragging = false;
            _capturedPointerId = null;
            IsHitTestVisible = false;
            UpdateThumbVisuals();
            return;
        }

        IsHitTestVisible = true;
        _thumbBorder.Width = _lastMetrics.ThumbWidth;
        _thumbBorder.Margin = new Thickness(
            HorizontalScrollbarMetrics.HorizontalInset + _lastMetrics.ThumbOffsetX,
            0,
            0,
            HorizontalScrollbarMetrics.BottomInset);

        if (offsetChanged && revealIfOffsetChanged)
        {
            RevealTemporarily();
        }
        else
        {
            UpdateThumbVisuals();
        }
    }

    private void ScrollViewer_ViewChanged(object? sender, ScrollViewerViewChangedEventArgs e)
    {
        SyncFromScrollViewer(revealIfOffsetChanged: true);
    }

    private void ScrollViewer_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }

    private void ContentElement_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }

    private void SubscribeSystemScrollbarPreference()
    {
        if (_uiSettings is not null)
        {
            return;
        }

        if (!OperatingSystem.IsWindowsVersionAtLeast(10, 0, 18362))
        {
            _autoHideScrollBars = true;
            return;
        }

        try
        {
            _uiSettings = new UISettings();
            _autoHideScrollBars = _uiSettings.AutoHideScrollBars;
            _uiSettings.AutoHideScrollBarsChanged += OnAutoHideScrollBarsChanged;
        }
        catch
        {
            _uiSettings = null;
            _autoHideScrollBars = true;
        }
    }

    private void UnsubscribeSystemScrollbarPreference()
    {
        if (_uiSettings is not null)
        {
            if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 18362))
            {
                try
                {
                    _uiSettings.AutoHideScrollBarsChanged -= OnAutoHideScrollBarsChanged;
                }
                catch
                {
                    // Ignore WinRT teardown races.
                }
            }
            _uiSettings = null;
        }
    }

    private void OnAutoHideScrollBarsChanged(UISettings sender, UISettingsAutoHideScrollBarsChangedEventArgs args)
    {
        if (!OperatingSystem.IsWindowsVersionAtLeast(10, 0, 18362))
        {
            return;
        }

        bool autoHide;
        try
        {
            autoHide = sender.AutoHideScrollBars;
        }
        catch
        {
            return;
        }

        _ = DispatcherQueue?.TryEnqueue(() => ApplyAutoHideScrollBars(autoHide));
    }

    private void ApplyAutoHideScrollBars(bool autoHide)
    {
        _autoHideScrollBars = autoHide;
        if (!_autoHideScrollBars)
        {
            _hideTimer.Stop();
        }
        else if (_isScrollbarVisible && !_isHovered && !_isDragging)
        {
            RestartHideTimer();
        }

        UpdateThumbVisuals();
    }

    private void HideTimer_Tick(object? sender, object e)
    {
        _hideTimer.Stop();
        if (_autoHideScrollBars && !_isHovered && !_isDragging)
        {
            _isScrollbarVisible = false;
            UpdateThumbVisuals();
        }
    }

    private void RevealTemporarily()
    {
        _isScrollbarVisible = true;
        UpdateThumbVisuals();
        if (_autoHideScrollBars && !_isHovered && !_isDragging)
        {
            RestartHideTimer();
        }
    }

    private void RestartHideTimer()
    {
        _hideTimer.Stop();
        _hideTimer.Start();
    }

    private void UpdateThumbVisuals()
    {
        var isVisible = HorizontalScrollbarMetrics.ShouldShowThumb(
            isScrollable: _lastMetrics.IsScrollable,
            autoHideScrollBars: _autoHideScrollBars,
            isTemporarilyVisible: _isScrollbarVisible,
            isHovered: _isHovered,
            isDragging: _isDragging);
        var isActive = _isHovered || _isDragging;

        if (_palette is { } palette)
        {
            _thumbBorder.Background = ThemeBrushHelper.BrushFromArgb(
                palette.Scheme.OnSurface,
                isActive ? ActiveThumbOpacity : IdleThumbOpacity);
        }

        _thumbBorder.Opacity = isVisible ? 1.0 : 0.0;
    }

    private void OnPointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _isHovered = true;
        if (!_lastMetrics.IsScrollable)
        {
            _isScrollbarVisible = false;
            UpdateThumbVisuals();
            return;
        }

        _hideTimer.Stop();
        _isScrollbarVisible = true;
        UpdateThumbVisuals();
    }

    private void OnPointerExited(object sender, PointerRoutedEventArgs e)
    {
        _isHovered = false;
        if (!_lastMetrics.IsScrollable)
        {
            _isScrollbarVisible = false;
            UpdateThumbVisuals();
            return;
        }

        if (_autoHideScrollBars && !_isDragging)
        {
            RestartHideTimer();
        }
        UpdateThumbVisuals();
    }

    private void OnPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (_scrollViewer is null || !_lastMetrics.IsScrollable)
        {
            return;
        }

        var point = e.GetCurrentPoint(this);
        if (!point.Properties.IsLeftButtonPressed)
        {
            return;
        }

        e.Handled = true;
        _isDragging = true;
        _isScrollbarVisible = true;
        _hideTimer.Stop();

        if (CapturePointer(e.Pointer))
        {
            _capturedPointerId = e.Pointer.PointerId;
        }

        var localX = point.Position.X - HorizontalScrollbarMetrics.HorizontalInset;
        var thumbStart = _lastMetrics.ThumbOffsetX;
        var thumbEnd = _lastMetrics.ThumbOffsetX + _lastMetrics.ThumbWidth;
        if (localX >= thumbStart && localX <= thumbEnd)
        {
            _dragStartThumbOffset = thumbStart;
        }
        else
        {
            var centeredThumbOffset = Math.Clamp(
                localX - _lastMetrics.ThumbWidth / 2.0,
                0.0,
                Math.Max(0.0, _lastTrackWidth - _lastMetrics.ThumbWidth));
            _dragStartThumbOffset = centeredThumbOffset;
            ScrollToThumbOffset(centeredThumbOffset);
        }

        _dragStartPointerX = localX;
        UpdateThumbVisuals();
    }

    private void OnPointerMoved(object sender, PointerRoutedEventArgs e)
    {
        if (!_isDragging || _scrollViewer is null || !_lastMetrics.IsScrollable)
        {
            return;
        }

        e.Handled = true;
        var localX = e.GetCurrentPoint(this).Position.X - HorizontalScrollbarMetrics.HorizontalInset;
        var delta = localX - _dragStartPointerX;
        ScrollToThumbOffset(_dragStartThumbOffset + delta);
    }

    private void OnPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        if (!_isDragging)
        {
            return;
        }

        e.Handled = true;
        if (_capturedPointerId == e.Pointer.PointerId)
        {
            ReleasePointerCapture(e.Pointer);
            _capturedPointerId = null;
        }

        EndDrag();
    }

    private void OnPointerCaptureLost(object sender, PointerRoutedEventArgs e)
    {
        _capturedPointerId = null;
        if (_isDragging)
        {
            EndDrag();
        }
    }

    private void EndDrag()
    {
        _isDragging = false;
        if (_autoHideScrollBars && !_isHovered && _lastMetrics.IsScrollable)
        {
            RestartHideTimer();
        }
        UpdateThumbVisuals();
    }

    private void ScrollToThumbOffset(double nextThumbOffset)
    {
        if (_scrollViewer is null || !_lastMetrics.IsScrollable)
        {
            return;
        }

        var targetOffset = HorizontalScrollbarMetrics.ContentOffsetXForThumbOffset(
            thumbOffsetX: nextThumbOffset,
            thumbWidth: _lastMetrics.ThumbWidth,
            trackWidth: _lastTrackWidth,
            maxScrollOffset: _lastMetrics.MaxScrollOffset);
        _scrollViewer.ChangeView(targetOffset, null, null, disableAnimation: true);
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }
}
